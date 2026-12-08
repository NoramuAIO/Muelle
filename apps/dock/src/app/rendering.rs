//! Dock composition, layout and frame rendering on the existing UI thread.

use std::time::Instant;

use anyhow::{Context, Result};
use muelle_core::{
    bounce,
    frame::{DockEdge, Frame as DockFrame},
    layout::{ItemKind, Metrics, layout},
    magnify::{Magnifier, magnify},
};
use muelle_shell::{
    appbar::Edge,
    power, recycle_bin,
    system::{animations_enabled, primary_monitor},
    tracker,
};
use windows::Win32::{Foundation::RECT, UI::WindowsAndMessaging::SetTimer};

use crate::scene::{Drag, Frame, Scene, SceneInput, SlotContent, Theme};

use super::{
    App, BADGE_CORNER, BOUNCE_HEIGHT, ENTER_HALO, Entry, FLOAT_MARGIN, LABEL_ROOM, LEAVE_HALO,
    RANGE_IN_ICONS, REORDER_DURATION, REVEAL_STRIP, ReorderMotion, Role, SHADOW_ROOM,
    SIDE_LABEL_MAX, START_ID, Stage, StageKey, TRIM_DELAY_MS, TRIM_TIMER, place, window_id,
    window_of,
};

/// One geometry source for every edge; the gap is already DPI-scaled by the caller.
fn dock_origin(
    screen: RECT,
    edge: DockEdge,
    top_inset: i32,
    size: (f32, f32),
    gap: f32,
) -> (f32, f32) {
    let (length, depth) = size;
    let centred = (screen.top + top_inset) as f32
        + (((screen.bottom - screen.top - top_inset) as f32 - length) / 2.0).round();
    match edge {
        DockEdge::Bottom => (
            screen.left as f32 + (((screen.right - screen.left) as f32 - length) / 2.0).round(),
            screen.bottom as f32 - gap - depth,
        ),
        DockEdge::Left => (screen.left as f32 + gap, centred),
        DockEdge::Right => (screen.right as f32 - gap - depth, centred),
    }
}

impl App {
    /// List of items: apps, recents, Downloads, and recycle bin, separated into
    /// sections as in macOS.
    pub(super) fn current_entries(&self) -> Vec<Entry> {
        let separator = || Entry {
            kind: ItemKind::Separator,
            id: None,
            role: Role::Folder,
            running: false,
            members: Vec::new(),
        };
        let icon = |id: &str, role: Role, running: bool| Entry {
            kind: ItemKind::Icon,
            id: Some(id.to_owned()),
            role,
            running,
            members: Vec::new(),
        };

        let mut entries: Vec<Entry> = self
            .roster
            .apps()
            .iter()
            .map(|app| match self.roster.group(&app.id) {
                Some(group) => Entry {
                    members: group.apps.clone(),
                    ..icon(&app.id, Role::Group, app.running)
                },
                None => icon(&app.id, Role::App, app.running),
            })
            .collect();
        if self.config.show_start {
            entries.insert(0, icon(START_ID, Role::Start, false));
        }
        if self.config.show_recents && !self.roster.recent().is_empty() {
            entries.push(separator());
            entries.extend(
                self.roster
                    .recent()
                    .iter()
                    .map(|id| icon(id, Role::App, false)),
            );
        }
        entries.push(separator());
        // Unless "show minimized windows" is on, minimized windows hide in
        // their app's icon instead of getting a thumbnail here.
        if self.config.show_minimized {
            entries.extend(
                self.minimized
                    .iter()
                    .map(|&hwnd| icon(&window_id(hwnd), Role::Window, false)),
            );
        }
        if let Some(folder) = &self.config.shortcuts_folder {
            entries.push(icon(folder, Role::Shortcuts, false));
        }
        if self.config.show_downloads
            && let Some(downloads) = &self.downloads
        {
            entries.push(icon(downloads, Role::Folder, false));
        }
        if self.config.show_trash {
            entries.push(icon(recycle_bin::PARSING_NAME, Role::Trash, false));
        }
        // Hiding fixed items can leave a section empty, or `dock.json` can disable separators.
        let show_seps = self.detailed.dock.show_separators;
        let mut previous_separator = true;
        entries.retain(|entry| {
            let separator = entry.kind == ItemKind::Separator;
            let keep = (!separator && true) || (show_seps && !previous_separator);
            previous_separator = separator;
            keep
        });
        while entries
            .last()
            .is_some_and(|entry| entry.kind == ItemKind::Separator)
        {
            entries.pop();
        }
        entries
    }

    /// A wallpaper change does not change scene keys. Refresh the host samples
    /// in place, preserving magnification, drag state and open previews/panels.
    pub(super) fn refresh_backdrops(&mut self) -> Result<()> {
        if let Some(stage) = &self.stage {
            self.gfx.refresh_backdrops(&stage.scene.root)?;
        }
        if let Some(bar) = &self.menubar {
            bar.refresh_backdrops(&self.gfx)?;
        }
        if let Some(preview) = &self.preview {
            preview.refresh_backdrops(&self.gfx)?;
        }
        if let Some(group) = &self.group_view {
            group.refresh_backdrops(&self.gfx)?;
        }
        if let Some(card) = &self.weather.card {
            card.refresh_backdrops(&self.gfx)?;
        }
        if let Some(card) = &self.dock_clock.card {
            card.refresh_backdrops(&self.gfx)?;
        }
        if let Some(popup) = &self.weather.popup {
            popup.refresh_backdrops(&self.gfx)?;
        }
        if let Some(center) = &self.notif_center {
            center.refresh_backdrops(&self.gfx)?;
        }
        if let Some(cc) = &self.control_center {
            cc.refresh_backdrops(&self.gfx)?;
        }
        if let Some(acc) = &self.accessory_widget {
            acc.refresh_backdrops(&self.gfx)?;
        }
        if let Some(hidden) = &self.hidden_icons {
            hidden.refresh_backdrops(&self.gfx)?;
        }
        if let Some(toasts) = &self.toast_overlay {
            toasts.refresh_backdrops(&self.gfx)?;
        }
        if let Some(tab) = &self.alt_tab {
            tab.refresh_backdrops(&self.gfx)?;
        }
        if let Some(view) = &self.task_view {
            view.refresh_backdrops(&self.gfx)?;
        }
        self.refresh_start_menu_backdrop()?;
        Ok(())
    }

    /// Recalculates sizes, positions, and scene for the current state. Does
    /// nothing if the scene inputs are unchanged, since many Windows notifications
    /// do not affect the dock.
    /// Rebuilds the dock even if nothing it shows changed, and puts its
    /// windows back in place: after the displays change (see `events`).
    pub(super) fn rebuild(&mut self) -> Result<()> {
        self.close_group_view();
        self.stage = None;
        self.refresh()
    }

    pub(super) fn refresh(&mut self) -> Result<()> {
        if let Some(bar) = &mut self.menubar
            && let Err(error) = bar.refresh(&self.gfx)
        {
            crate::recovery::graphics_error(&error);
            muelle_shell::log::line(&format!("actualización de la barra superior: {error:#}"));
        }
        self.refresh_dock()
    }

    /// The dock alone, without redrawing the menu bar: moving the dock to
    /// another display changes nothing on the bar, and redrawing it took
    /// 25-50 ms of that move.
    pub(super) fn refresh_dock(&mut self) -> Result<()> {
        let monitor = self
            .dock_monitor()
            .context("no se pudo consultar el monitor del dock")?;
        let edge = self.position();
        let key = StageKey {
            edge_gap: self.config.dock_edge_gap,
            screen: monitor.screen,
            edge,
            top_inset: self.menu_bar_inset(monitor.screen, edge),
            scale: monitor.scale,
            look: crate::appearance::current(),
            bin_full: self.bin_full,
            auto_hide: self.config.auto_hide,
            smart_hide: self.config.smart_hide,
            icon_size: self.config.icon_size,
            density: self.config.dock_density,
            max_scale: self.config.max_scale(),
            indicators: self.config.show_indicators,
            weather: self.config.weather,
            weather_pos: self.config.weather_position,
            dock_clock: self.config.dock_clock,
            dock_clock_pos: self.config.dock_clock_position,
            corner_radius_bits: self.detailed.dock.corner_radius_px.to_bits(),
            glass_opacity_bits: self.detailed.dock.glass_opacity.to_bits(),
            hiding_bg: self
                .config
                .hides_automatically()
                .then(|| {
                    self.config
                        .dock_hiding_background
                        .as_deref()
                        .and_then(muelle_config::Config::parse_hex_rgb)
                        .map(|(r, g, b)| [r, g, b])
                })
                .flatten(),
            hiding_opacity: self
                .config
                .hides_automatically()
                .then_some(self.config.dock_hiding_opacity)
                .flatten(),
            magnification_range_bits: self.detailed.dock.magnification_range_px.to_bits(),
            icon_gap_mult_bits: self.detailed.dock.icon_gap_multiplier.to_bits(),
            entries: self.current_entries(),
        };
        if self.stage.as_ref().is_some_and(|stage| stage.key == key) {
            return Ok(());
        }
        self.close_preview();
        // Retained popups belong to the material/DPI/display they opened with.
        // Close a stale group on these events, as we already do for previews;
        // ordinary roster/attention changes still keep its current visual tree.
        let popup_context_changed = self
            .stage
            .as_ref()
            .is_some_and(|stage| stage.key.screen != key.screen);
        if let Some(view) = &self.group_view
            && (popup_context_changed
                || !view.matches_context(Theme::new(key.look), key.scale, key.edge)
                || self
                    .roster
                    .group(&view.group_id)
                    .is_none_or(|group| group.apps.as_slice() != view.apps()))
        {
            self.close_group_view();
        }

        let scale = monitor.scale;
        let max_scale = key.max_scale;
        let (gap, padding) = key.density.spacing();
        let mut metrics = Metrics {
            icon: key.icon_size as f32,
            gap: gap * self.detailed.dock.icon_gap_multiplier.clamp(0.5, 2.0),
            padding,
            ..Metrics::DEFAULT
        }
        .scaled(scale);
        let theme = Theme::new(key.look)
            .with_glass_opacity(self.detailed.dock.glass_opacity)
            .with_hiding_style(key.hiding_bg.map(|[r, g, b]| (r, g, b)), key.hiding_opacity);
        let px = |logical: f32| (logical * scale).round();
        let screen = monitor.screen;
        let screen_width = (screen.right - screen.left) as f32;
        // On a side, the dock runs down the height left under the menu bar.
        let span_start = (screen.top + key.top_inset) as f32;
        let length_room = if edge.is_vertical() {
            screen.bottom as f32 - span_start
        } else {
            screen_width
        };
        let kinds: Vec<ItemKind> = key.entries.iter().map(|entry| entry.kind).collect();
        let spec = crate::dock_widgets::WidgetsSpec {
            weather: key.weather,
            weather_pos: key.weather_pos,
            clock: key.dock_clock,
            clock_pos: key.dock_clock_pos,
        };
        let make_layout = |metrics: &Metrics| {
            let mut dock = layout(&kinds, metrics);
            crate::dock_widgets::reserve_dock_widgets(spec, &mut dock, metrics, edge);
            dock
        };
        let mut dock = make_layout(&metrics);
        let margin = px(key.edge_gap as f32);
        let corner_margin = margin.max(px(FLOAT_MARGIN));
        let mag_factor = (self.detailed.dock.magnification_range_px / 210.0).clamp(0.35, 2.0);
        let weather_cap = if edge.is_vertical() { 1.06 } else { 1.08 };
        let corners_for = |m: &Metrics| {
            crate::dock_widgets::corner_clearances(spec, m, edge, corner_margin, weather_cap)
        };
        let (mut far_left_clear, mut far_right_clear) = corners_for(&metrics);
        // Reserve full hover magnification + widget expansion along EVERY edge (including Bottom
        // on narrow vertical/portrait monitors) and leave room for corner capsules cleanly.
        let spread_for = |m: &Metrics| -> f32 {
            let mag = Magnifier {
                range: RANGE_IN_ICONS * mag_factor * (m.icon + m.gap),
                max_scale,
            }
            .max_growth();
            let side_growth_extra = crate::weather::extra_length(m.icon, edge, weather_cap)
                + crate::weather::clock_extra_length(m.icon, edge, weather_cap);
            mag.max(if spec.has_in_dock() {
                side_growth_extra * 2.0
            } else {
                0.0
            })
        };
        for _ in 0..4 {
            let spread = spread_for(&metrics);
            let avail =
                (length_room - far_left_clear - far_right_clear - 2.0 * px(FLOAT_MARGIN)).max(1.0);
            if dock.width + spread <= avail || metrics.icon <= 14.0 * scale {
                break;
            }
            let ratio = (avail / (dock.width + spread)).clamp(0.35, 0.999);
            metrics = metrics.scaled(ratio);
            dock = make_layout(&metrics);
            (far_left_clear, far_right_clear) = corners_for(&metrics);
        }
        dock.width = dock.width.round();
        let has_dock_right = (spec.weather
            && spec.weather_pos == muelle_config::DockWidgetPosition::DockRight)
            || (spec.clock && spec.clock_pos == muelle_config::DockWidgetPosition::DockRight);
        if !has_dock_right {
            dock.elastic_width = dock.width;
        }
        dock.height = dock.height.round();

        self.entries = key.entries.clone();
        self.prepare_assets(
            (metrics.icon * max_scale).round().max(1.0) as u32,
            scale,
            key.look,
            edge,
        );

        let magnifier = Magnifier {
            range: RANGE_IN_ICONS * mag_factor * (metrics.icon + metrics.gap),
            max_scale,
        };

        let side_growth = (magnifier.max_growth() / 2.0)
            .ceil()
            .max(if spec.has_in_dock() {
                (crate::weather::extra_length(metrics.icon, edge, weather_cap)
                    + crate::weather::clock_extra_length(metrics.icon, edge, weather_cap))
                .ceil()
            } else {
                0.0
            });
        let rise = (metrics.icon * (max_scale - 1.0)).ceil();

        // Position relative to the screen, not the work area; the work area
        // already excludes the strip reserved by the dock.
        let (mut dock_x, mut dock_y) = dock_origin(
            screen,
            edge,
            key.top_inset,
            (dock.width, dock.height),
            margin,
        );
        if far_left_clear > 0.0 || far_right_clear > 0.0 {
            let fitted = crate::dock_widgets::fit_dock_along(
                span_start,
                length_room,
                dock.width,
                side_growth,
                side_growth,
                far_left_clear,
                far_right_clear,
            );
            if edge.is_vertical() {
                dock_y = fitted;
            } else {
                dock_x = fitted;
            }
        }
        let frame = DockFrame::new(edge, (dock_x, dock_y), dock.height);
        // A hidden dock leaves the whole screen to maximized windows.
        let strip = if self.config.hides_automatically() {
            0
        } else {
            (dock.height + margin + px(FLOAT_MARGIN)) as i32
        };
        // The resting dock's box on screen: across the edge it is as deep as
        // the layout is tall.
        let (box_width, box_height) = if edge.is_vertical() {
            (dock.height, dock.width)
        } else {
            (dock.width, dock.height)
        };
        let (dock_right, dock_bottom) = (dock_x + box_width, dock_y + box_height);
        // Room around the dock, in its own terms: before and after it along
        // the edge, inward (where icons grow and labels show) and outward.
        // Clamped strictly inside `screen` so portrait/narrow monitors and
        // multi-monitor neighbors never see overflow or off-edge spills.
        let min_y = screen.top + key.top_inset;
        let zone = move |before: f32, inward: f32, after: f32, outward: f32| match edge {
            DockEdge::Bottom => RECT {
                left: ((dock_x - before) as i32).max(screen.left),
                top: ((dock_y - inward) as i32).max(screen.top),
                right: ((dock_right + after) as i32).min(screen.right),
                bottom: ((dock_bottom + outward) as i32).min(screen.bottom),
            },
            DockEdge::Left => RECT {
                left: ((dock_x - outward) as i32).max(screen.left),
                top: ((dock_y - before) as i32).max(min_y),
                right: ((dock_right + inward) as i32).min(screen.right),
                bottom: ((dock_bottom + after) as i32).min(screen.bottom),
            },
            DockEdge::Right => RECT {
                left: ((dock_x - inward) as i32).max(screen.left),
                top: ((dock_y - before) as i32).max(min_y),
                right: ((dock_right + outward) as i32).min(screen.right),
                bottom: ((dock_bottom + after) as i32).min(screen.bottom),
            },
        };

        let room = px(SHADOW_ROOM);
        // Labels show inward of the icon: above it on the bottom, beside it
        // on a side, where they need their full width.
        let label_room = if edge.is_vertical() {
            let widest = self
                .assets
                .values()
                .filter_map(|asset| asset.label.as_ref())
                .chain(&self.remove_label)
                .map(|label| label.width)
                .fold(0.0_f32, f32::max);
            px(12.0) + widest.min(px(SIDE_LABEL_MAX))
        } else {
            px(LABEL_ROOM)
        };
        let (room_x, room_top) = (room + side_growth, rise + label_room);
        let window_zone = zone(room_x, room_top, room_x, room.max(margin));
        let window_frame = DockFrame::new(
            edge,
            (
                dock_x - window_zone.left as f32,
                dock_y - window_zone.top as f32,
            ),
            dock.height,
        );
        let contents: Vec<SlotContent<'_>> = self
            .entries
            .iter()
            .map(|entry| {
                let asset = entry.id.as_ref().and_then(|id| self.assets.get(id));
                let badge = entry
                    .id
                    .as_deref()
                    .and_then(window_of)
                    .and_then(|hwnd| self.windows.iter().find(|window| window.hwnd == hwnd))
                    .and_then(|window| self.assets.get(&window.app_id))
                    .and_then(|asset| asset.icon.as_ref());
                SlotContent {
                    icon: asset.and_then(|asset| asset.icon.as_ref()),
                    label: asset.and_then(|asset| asset.label.as_ref()),
                    running: entry.running && self.config.show_indicators,
                    badge,
                }
            })
            .collect();
        let scene = Scene::build_with_radius(
            &self.gfx,
            &SceneInput {
                layout: &dock,
                contents: &contents,
                theme,
                scale,
                frame: window_frame,
                remove_label: self.remove_label.as_ref(),
            },
            self.detailed.dock.corner_radius_px,
        )?;
        let reorder = self.stage.as_ref().and_then(|previous| {
            // Do not interpolate between monitors or on a theme-only rebuild.
            if self.fullscreen
                || previous.key.screen != key.screen
                || previous.key.edge != key.edge
                || previous.scale != scale
                || previous
                    .key
                    .entries
                    .iter()
                    .map(|entry| &entry.id)
                    .eq(key.entries.iter().map(|entry| &entry.id))
                || !animations_enabled()
            {
                return None;
            }
            let state = magnify(&dock, self.cursor, self.amount.value, &magnifier);
            let offsets: Vec<f32> = key
                .entries
                .iter()
                .zip(&state.rects)
                .map(|(entry, rect)| {
                    let Some(id) = entry.id.as_deref() else {
                        return 0.0;
                    };
                    if self
                        .drag
                        .as_ref()
                        .is_some_and(|drag| drag.id == id && !drag.from_group)
                    {
                        return 0.0;
                    }
                    let Some(index) = previous
                        .key
                        .entries
                        .iter()
                        .position(|entry| entry.id.as_deref() == Some(id))
                    else {
                        return 0.0;
                    };
                    // Start from the currently drawn icon, including any earlier
                    // move still in progress when the user crosses another slot.
                    let along = if edge.is_vertical() { dock_y } else { dock_x };
                    previous.scene.slot_along(index).map_or(0.0, |drawn| {
                        previous.along_origin() + drawn - along - rect.x
                    })
                })
                .collect();
            offsets
                .iter()
                .any(|offset| offset.abs() >= 0.5)
                .then(|| ReorderMotion {
                    started: Instant::now(),
                    offsets,
                })
        });
        self.target.SetRoot(&scene.root)?;

        let (enter, leave) = (px(ENTER_HALO), px(LEAVE_HALO));
        let stage = Stage {
            key,
            window_zone,
            scene,
            reorder,
            magnifier,
            icon: metrics.icon,
            gap: metrics.gap,
            scale,
            frame,
            window_frame,
            rest_zone: zone(enter, enter, enter, enter.max(margin)),
            hover_zone: zone(
                side_growth + leave,
                rise + leave,
                side_growth + leave,
                leave.max(margin),
            ),
            // The thin strip at the screen edge that reveals a hidden dock,
            // as long as the dock (plus how far its icons spread).
            edge_zone: match edge {
                DockEdge::Bottom => RECT {
                    left: ((dock_x - side_growth) as i32).max(screen.left),
                    top: screen.bottom - REVEAL_STRIP,
                    right: ((dock_right + side_growth) as i32).min(screen.right),
                    bottom: screen.bottom,
                },
                DockEdge::Left => RECT {
                    left: screen.left,
                    top: ((dock_y - side_growth) as i32).max(min_y),
                    right: screen.left + REVEAL_STRIP,
                    bottom: ((dock_bottom + side_growth) as i32).min(screen.bottom),
                },
                DockEdge::Right => RECT {
                    left: screen.right - REVEAL_STRIP,
                    top: ((dock_y - side_growth) as i32).max(min_y),
                    right: screen.right,
                    bottom: ((dock_bottom + side_growth) as i32).min(screen.bottom),
                },
            },
            slide_distance: dock.height + margin + room,
            weather_place: None,
            clock_place: None,
            layout: dock,
        };
        self.stage = Some(stage);
        self.update_smart_hiding()?;
        self.sync_badge_visuals()?;
        self.place_windows()?;
        self.schedule_trim();
        self.render()?;
        // Last: reserving space is a synchronous call to Explorer (40-60 ms
        // measured), and the dock is already on screen meanwhile.
        let automatic = self.config.hides_automatically();
        let side = match edge {
            DockEdge::Bottom => Edge::Bottom,
            DockEdge::Left => Edge::Left,
            DockEdge::Right => Edge::Right,
        };
        if let Some(appbar) = &mut self.appbar {
            // Only reserve an OS AppBar strip along Bottom; ABE_LEFT / ABE_RIGHT causes
            // Windows Explorer desktop icon reflow and work-area corruption with Menu Bar.
            // Side docks still clamp maximized/snapped windows cleanly via `dock_clearance`.
            let bar_strip = if side == Edge::Bottom { strip } else { 0 };
            let reservation = if bar_strip <= 0 {
                primary_monitor().map_or(screen, |primary| primary.screen)
            } else {
                screen
            };
            appbar.reserve(side, reservation, bar_strip);
        }
        let next_clearance = (!automatic && !self.fullscreen)
            .then(|| tracker::dock_strip_rect(side, screen, strip).map(|r| (side, r, screen)))
            .flatten();
        if self.dock_clearance != next_clearance {
            if let Some((old_edge, old_strip, old_screen)) = self.dock_clearance {
                tracker::restore_maximized_at_dock(old_edge, old_strip, old_screen);
            }
            if let Some((new_edge, new_strip, new_screen)) = next_clearance {
                tracker::push_maximized_clear_of_dock(new_edge, new_strip, new_screen);
            }
            self.dock_clearance = next_clearance;
        }
        Ok(())
    }

    pub(super) fn place_windows(&self) -> Result<()> {
        let Some(stage) = &self.stage else {
            return Ok(());
        };
        let visible = !self.fullscreen;
        place(self.visual, &stage.window_zone, visible)?;
        // Preserve the expanded input area if the cursor is already over the
        // dock (for example, after launching an app with a dock click).
        let input_zone = if self.hovering || self.drag.is_some() {
            &stage.hover_zone
        } else if self.config.hides_automatically() && self.slide.target == 1.0 {
            &stage.edge_zone
        } else {
            &stage.rest_zone
        };
        place(self.input, input_zone, visible)?;
        if let Some(card) = &self.weather.card {
            card.raise();
        }
        if let Some(card) = &self.dock_clock.card {
            card.raise();
        }
        Ok(())
    }

    pub(super) fn schedule_trim(&self) {
        // SAFETY: `self.input` is this live window, and this call runs on its UI thread.
        unsafe { SetTimer(Some(self.input), TRIM_TIMER, TRIM_DELAY_MS, None) };
    }

    pub(super) fn trim_if_idle(&self) {
        if !self.hovering && !self.is_animating() {
            if let Err(error) = self.flush_weather_drawings() {
                crate::recovery::graphics_error(&error);
                muelle_shell::log::line(&format!("liberación gráfica del clima: {error:#}"));
            }
            power::trim_memory();
        }
    }

    pub(super) fn render(&mut self) -> Result<()> {
        self.sync_companion();
        let Some(stage) = &mut self.stage else {
            self.sync_weather();
            self.sync_dock_clock();
            return Ok(());
        };
        let mut state = magnify(
            &stage.layout,
            self.cursor,
            self.amount.value,
            &stage.magnifier,
        );
        let now = Instant::now();
        if let Some(motion) = &stage.reorder {
            let elapsed = now.saturating_duration_since(motion.started);
            if elapsed >= REORDER_DURATION {
                stage.reorder = None;
            } else {
                let remaining = 1.0 - elapsed.as_secs_f32() / REORDER_DURATION.as_secs_f32();
                let ease = remaining * remaining;
                for (rect, offset) in state.rects.iter_mut().zip(&motion.offsets) {
                    rect.x += offset * ease;
                }
            }
        }
        self.hovered = (self.hovering || self.pointed)
            .then(|| state.icon_at(&stage.layout, self.cursor, stage.gap))
            .flatten();

        let lift_of = |id: &str| {
            let bounce = self.bounces.get(id).map_or(0.0, |bounce| {
                let elapsed = now.duration_since(bounce.start).as_secs_f32();
                bounce::lift(elapsed, stage.icon * BOUNCE_HEIGHT)
            });
            let switch = self
                .focus_switch
                .as_ref()
                .filter(|(active_id, _)| active_id == id)
                .map_or(0.0, |(_, started)| {
                    super::focus_switch_lift(
                        now.saturating_duration_since(*started).as_secs_f32(),
                        stage.icon,
                    )
                });
            bounce.max(switch)
        };
        // A group bounces for any of its apps (opening, asking for attention).
        let lifts: Vec<f32> = self
            .entries
            .iter()
            .map(|entry| match entry.role {
                Role::Group => entry
                    .members
                    .iter()
                    .map(|app| lift_of(app.as_str()))
                    .fold(entry.id.as_deref().map_or(0.0, lift_of), f32::max),
                _ => entry.id.as_deref().map_or(0.0, lift_of),
            })
            .collect();

        let drag = self.drag.as_ref().and_then(|drag| {
            Some(Drag {
                index: self
                    .entries
                    .iter()
                    .position(|entry| entry.id.as_deref() == Some(drag.id.as_str()))?,
                center: stage.to_dock(drag.point),
                removing: drag.removing,
                ghost: drag.from_group,
            })
        });
        let target = self
            .drag
            .as_ref()
            .and_then(|drag| drag.merge.as_deref())
            .and_then(|merge| {
                self.entries
                    .iter()
                    .position(|entry| entry.id.as_deref() == Some(merge))
            });
        if drag.is_some() {
            self.hovered = None;
        }
        // The open group's name would cover its unfolded apps.
        let open_group = self.group_view.as_ref().and_then(|view| {
            self.entries
                .iter()
                .position(|entry| entry.id.as_deref() == Some(view.group_id.as_str()))
        });
        let at_rest = self.amount.value == 0.0
            && self.bounces.is_empty()
            && self.focus_switch.is_none()
            && self.slide.is_settled()
            && stage.reorder.is_none()
            && drag.is_none();
        let slide = self.slide.value * stage.slide_distance;
        let cap = if stage.frame.edge.is_vertical() {
            1.06
        } else {
            1.08
        };
        let weather_scale = if self.config.weather {
            self.weather.hover_zoom.value.clamp(1.0, cap)
        } else {
            1.0
        };
        let clock_scale = if self.config.dock_clock {
            self.dock_clock.hover_zoom.value.clamp(1.0, cap)
        } else {
            1.0
        };
        let spec = crate::dock_widgets::WidgetsSpec {
            weather: stage.key.weather,
            weather_pos: stage.key.weather_pos,
            clock: stage.key.dock_clock,
            clock_pos: stage.key.dock_clock_pos,
        };
        let (span_start, span_end, dock_origin_along) = if stage.frame.edge.is_vertical() {
            (
                (stage.key.screen.top + stage.key.top_inset) as f32,
                stage.key.screen.bottom as f32,
                stage.frame.origin.1,
            )
        } else {
            (
                stage.key.screen.left as f32,
                stage.key.screen.right as f32,
                stage.frame.origin.0,
            )
        };
        let corner_margin = (stage.key.edge_gap as f32 * stage.scale)
            .round()
            .max((FLOAT_MARGIN * stage.scale).round());
        let placed = crate::dock_widgets::place_widgets(&crate::dock_widgets::PlaceInput {
            spec,
            frame: stage.frame,
            dock_height: stage.layout.height,
            icon: stage.icon,
            gap: stage.gap,
            rest_left: state.left,
            rest_right: state.right,
            span_start,
            span_end,
            dock_origin_along,
            corner_margin,
            slide,
            weather_scale,
            clock_scale,
        });
        state.left -= placed.extra_left;
        state.right += placed.extra_right;
        stage.weather_place = placed.weather;
        stage.clock_place = placed.clock;
        stage.scene.apply(&Frame {
            state: &state,
            hovered: self.hovered.filter(|&index| {
                self.preview.is_none() && !self.menu_open && open_group != Some(index)
            }),
            lifts: &lifts,
            drag,
            target,
            slide,
            snap: at_rest,
        })?;

        let visible = !self.fullscreen;
        for (entry, rect) in self.entries.iter().zip(&state.rects) {
            if let Some(hwnd) = entry.id.as_deref().and_then(window_of) {
                let box_ = stage.window_frame.rect(*rect);
                let (slide_x, slide_y) = stage.window_frame.outward(slide);
                let slot = (box_.x + slide_x, box_.y + slide_y, box_.width, box_.height);
                let has_badge = self
                    .windows
                    .iter()
                    .find(|window| window.hwnd == hwnd)
                    .and_then(|window| self.assets.get(&window.app_id))
                    .is_some_and(|asset| asset.icon.is_some());
                let corner = if has_badge { BADGE_CORNER } else { 0.0 };
                let opacity = match self.flights.iter().find(|flight| flight.hwnd == hwnd) {
                    _ if !visible => 0,
                    Some(flight) => flight.landing_opacity(now),
                    None => 255,
                };
                self.thumbnails.place(hwnd, slot, corner, opacity);
            }
        }
        self.sync_weather();
        self.sync_dock_clock();
        Ok(())
    }
}

#[cfg(test)]
mod placement_tests {
    use super::*;

    #[test]
    fn edge_distance_is_scaled_on_every_edge_and_negative_monitor_coordinates() {
        let screen = RECT {
            left: -1920,
            top: -1200,
            right: 0,
            bottom: 0,
        };
        for scale in [1.0, 1.25, 1.5, 2.0] {
            for logical_gap in [0.0, 8.0, 32.0] {
                let gap = logical_gap * scale;
                let size = (600.0 * scale, 64.0 * scale);
                for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
                    let (x, y) = dock_origin(screen, edge, (32.0 * scale) as i32, size, gap);
                    let distance = match edge {
                        DockEdge::Bottom => screen.bottom as f32 - (y + size.1),
                        DockEdge::Left => x - screen.left as f32,
                        DockEdge::Right => screen.right as f32 - (x + size.1),
                    };
                    assert_eq!(distance, gap, "{edge:?}, scale={scale}");
                    assert!(x >= screen.left as f32 && y >= screen.top as f32);
                }
            }
        }
    }
}
