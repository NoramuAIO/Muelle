//! Dock integration for Muelle Control Center (Quick Settings) and Wireless Accessory Battery Widget.

use std::thread;

use anyhow::Result;
use muelle_shell::{
    accessories::Device as AccessoryDevice, control_center as shell_cc, system::monitor_at,
};
use windows::Win32::Foundation::{HWND, POINT, RECT};

use crate::{
    accessory_widget::AccessoryWidget,
    control_center::{
        ControlAction, ControlCenter, ControlPage, DecodedControlEvent, decode_cc_event,
        media_control_for, take_snapshot,
    },
    start_menu::DecodedEvent,
};

use super::{App, Outside};

impl App {
    pub(super) fn toggle_control_center(&mut self, screen: RECT, bar_bounds: RECT) -> Result<()> {
        if self.control_center.take().is_some() {
            return Ok(());
        }
        if !self.config.menu_bar
            || !self.config.menu_bar_control_center
            || !self.detailed.control_center.enabled
            || !self.detailed.menubar.replace_quick_settings
        {
            return Ok(());
        }
        self.dismiss_floating_panels(false);
        let scale = monitor_at(POINT {
            x: bar_bounds.left + 8,
            y: bar_bounds.top + 8,
        })
        .map_or(1.0, |m| m.scale);
        let (wifi_on, bluetooth_on, vol_pct, vol_muted, battery_text, media) = self
            .menubar
            .as_ref()
            .map_or((false, false, 0, false, None, None), |bar| {
                bar.control_center_state()
            });
        let cc = ControlCenter::open(
            &self.gfx,
            screen,
            bar_bounds,
            scale,
            crate::appearance::control_center(),
            self.detailed.control_center.clone(),
            media,
            wifi_on,
            bluetooth_on,
            vol_pct,
            vol_muted,
            battery_text,
        )?;
        self.control_center = Some(cc);
        Ok(())
    }

    pub(super) fn sync_control_center(&mut self) -> Result<()> {
        if !self.config.menu_bar
            || !self.config.menu_bar_control_center
            || !self.detailed.control_center.enabled
            || !self.detailed.menubar.replace_quick_settings
        {
            self.control_center = None;
            return Ok(());
        }
        let state = self.menubar.as_ref().map(|bar| bar.control_center_state());
        let look = crate::appearance::control_center();
        let cfg = self.detailed.control_center.clone();
        if let Some(cc) = &mut self.control_center {
            cc.look = look;
            cc.cfg = cfg;
            if let Some((wifi_on, bluetooth_on, vol_pct, vol_muted, battery_text, media)) = state {
                cc.wifi_on = wifi_on;
                cc.bluetooth_on = bluetooth_on;
                cc.volume_percent = vol_pct;
                cc.volume_muted = vol_muted;
                cc.battery_text = battery_text;
                cc.media = media;
            }
            cc.rebuild(&self.gfx)?;
        }
        Ok(())
    }

    pub(super) fn control_center_snapshot_ready(&mut self, hwnd: HWND, ptr: isize) -> Result<()> {
        let Some(snap) = take_snapshot(ptr) else {
            return Ok(());
        };
        if let Some(cc) = &mut self.control_center
            && cc.hwnd() == hwnd
        {
            cc.set_snapshot(&self.gfx, snap)?;
        }
        Ok(())
    }

    pub(super) fn control_center_event(
        &mut self,
        hwnd: HWND,
        raw: isize,
    ) -> Result<Option<Outside>> {
        if !self
            .control_center
            .as_ref()
            .is_some_and(|cc| cc.hwnd() == hwnd)
        {
            return Ok(None);
        }
        let Some(decoded) = decode_cc_event(raw) else {
            return Ok(None);
        };
        match decoded {
            DecodedControlEvent::Move(point) => {
                if let Some(pct) = self
                    .control_center
                    .as_ref()
                    .and_then(|cc| cc.handle_move(point))
                {
                    if let Some(bar) = &mut self.menubar {
                        let _ = bar.set_control_center_volume(pct);
                    }
                    if let Some(cc) = &mut self.control_center {
                        cc.set_volume_state(&self.gfx, pct, false)?;
                    }
                }
            }
            DecodedControlEvent::Base(DecodedEvent::Close | DecodedEvent::CloseAll) => {
                self.control_center = None;
            }
            DecodedControlEvent::Base(DecodedEvent::Press(point)) => {
                if let Some(pct) = self
                    .control_center
                    .as_mut()
                    .and_then(|cc| cc.handle_press(point))
                {
                    if let Some(bar) = &mut self.menubar {
                        let _ = bar.set_control_center_volume(pct);
                    }
                    if let Some(cc) = &mut self.control_center {
                        cc.set_volume_state(&self.gfx, pct, false)?;
                    }
                }
            }
            DecodedControlEvent::Base(DecodedEvent::Release(point)) => {
                let action = self
                    .control_center
                    .as_mut()
                    .and_then(|cc| cc.handle_release(point));
                let Some(action) = action else {
                    return Ok(None);
                };
                if let Some(mc) = media_control_for(&action) {
                    if let Some(bar) = &self.menubar {
                        bar.send_control_center_media(mc);
                    }
                    return Ok(None);
                }
                match action {
                    ControlAction::ToggleMute => {
                        if let Some(bar) = &mut self.menubar {
                            bar.toggle_control_center_mute(&self.gfx)?;
                        }
                        self.sync_control_center()?;
                    }
                    ControlAction::SetVolume(pct) => {
                        if let Some(bar) = &mut self.menubar {
                            let _ = bar.set_control_center_volume(pct);
                        }
                        if let Some(cc) = &mut self.control_center {
                            cc.set_volume_state(&self.gfx, pct, false)?;
                        }
                    }
                    ControlAction::BackToMain => {
                        if let Some(cc) = &mut self.control_center {
                            cc.set_page(&self.gfx, ControlPage::Main)?;
                        }
                    }
                    ControlAction::OpenSoundOutputPage => {
                        if let Some(cc) = &mut self.control_center {
                            cc.set_page(&self.gfx, ControlPage::SoundOutput)?;
                        }
                    }
                    ControlAction::OpenProjectPage => {
                        if let Some(cc) = &mut self.control_center {
                            cc.set_page(&self.gfx, ControlPage::Project)?;
                        }
                    }
                    ControlAction::OpenAccessibilityPage => {
                        if let Some(cc) = &mut self.control_center {
                            cc.set_page(&self.gfx, ControlPage::Accessibility)?;
                        }
                    }
                    ControlAction::SelectAudioOutput(id) => {
                        let target_hwnd = hwnd.0 as isize;
                        thread::Builder::new()
                            .name("muelle-audio-out".into())
                            .spawn(move || {
                                let _ = shell_cc::set_default_audio_output(&id);
                                crate::control_center::spawn_snapshot_read(HWND(
                                    target_hwnd as *mut _,
                                ));
                            })
                            .ok();
                    }
                    ControlAction::SelectProjectMode(mode) => {
                        if let Some(cc) = &mut self.control_center {
                            cc.project_mode = Some(mode);
                            cc.rebuild(&self.gfx)?;
                        }
                        thread::Builder::new()
                            .name("muelle-project".into())
                            .spawn(move || shell_cc::set_project_mode(mode))
                            .ok();
                    }
                    ControlAction::OpenWirelessDisplay => {
                        self.control_center = None;
                        thread::Builder::new()
                            .name("muelle-wireless-disp".into())
                            .spawn(shell_cc::open_wireless_display)
                            .ok();
                    }
                    ControlAction::ToggleWifi => {
                        self.control_center = None;
                        thread::Builder::new()
                            .name("muelle-wifi".into())
                            .spawn(shell_cc::toggle_wifi)
                            .ok();
                    }
                    ControlAction::ToggleBluetooth => {
                        self.control_center = None;
                        thread::Builder::new()
                            .name("muelle-bt".into())
                            .spawn(shell_cc::toggle_bluetooth)
                            .ok();
                    }
                    ControlAction::ToggleNightLight => {
                        self.control_center = None;
                        thread::Builder::new()
                            .name("muelle-night".into())
                            .spawn(shell_cc::toggle_night_light)
                            .ok();
                    }
                    ControlAction::ToggleEnergySaver => {
                        self.control_center = None;
                        thread::Builder::new()
                            .name("muelle-saver".into())
                            .spawn(shell_cc::open_energy_saver)
                            .ok();
                    }
                    ControlAction::ToggleNearbySharing => {
                        self.control_center = None;
                        thread::Builder::new()
                            .name("muelle-nearby".into())
                            .spawn(shell_cc::open_nearby_sharing)
                            .ok();
                    }
                    ControlAction::ToggleLiveCaptions => {
                        let target = hwnd.0 as isize;
                        thread::Builder::new()
                            .name("muelle-captions".into())
                            .spawn(move || {
                                shell_cc::toggle_live_captions();
                                crate::control_center::spawn_snapshot_read(HWND(target as *mut _));
                            })
                            .ok();
                    }
                    ControlAction::ToggleMagnifier => {
                        let target = hwnd.0 as isize;
                        thread::Builder::new()
                            .name("muelle-magnifier".into())
                            .spawn(move || {
                                shell_cc::toggle_magnifier();
                                crate::control_center::spawn_snapshot_read(HWND(target as *mut _));
                            })
                            .ok();
                    }
                    ControlAction::ToggleNarrator => {
                        let target = hwnd.0 as isize;
                        thread::Builder::new()
                            .name("muelle-narrator".into())
                            .spawn(move || {
                                shell_cc::toggle_narrator();
                                crate::control_center::spawn_snapshot_read(HWND(target as *mut _));
                            })
                            .ok();
                    }
                    ControlAction::ToggleColorFilters => {
                        shell_cc::toggle_color_filters();
                        if let Some(cc) = &self.control_center {
                            cc.refresh_async();
                        }
                    }
                    ControlAction::ToggleMonoAudio => {
                        shell_cc::toggle_mono_audio();
                        if let Some(cc) = &self.control_center {
                            cc.refresh_async();
                        }
                    }
                    ControlAction::OpenHighContrast => {
                        self.control_center = None;
                        thread::Builder::new()
                            .name("muelle-hc".into())
                            .spawn(shell_cc::open_high_contrast_settings)
                            .ok();
                    }
                    ControlAction::OpenMoreAccessibility => {
                        self.control_center = None;
                        thread::Builder::new()
                            .name("muelle-acc".into())
                            .spawn(shell_cc::open_accessibility_settings)
                            .ok();
                    }
                    ControlAction::OpenSettings => {
                        self.control_center = None;
                        return Ok(Some(Outside::OpenSettings));
                    }
                    ControlAction::MediaPrev
                    | ControlAction::MediaPlayPause
                    | ControlAction::MediaNext => {}
                }
            }
            _ => {}
        }
        Ok(None)
    }

    pub(super) fn toggle_accessory_widget(
        &mut self,
        screen: RECT,
        anchor_x: i32,
        bar_bottom: i32,
        devices: Vec<AccessoryDevice>,
    ) -> Result<()> {
        if self.accessory_widget.take().is_some() {
            return Ok(());
        }
        if !self.config.menu_bar
            || !self.config.accessory_battery
            || !self.config.accessory_widget_on_click
            || !self.detailed.accessories.open_widget_on_click
        {
            return Ok(());
        }
        self.dismiss_floating_panels(false);
        let scale = monitor_at(POINT {
            x: anchor_x,
            y: bar_bottom.saturating_sub(4),
        })
        .map_or(1.0, |m| m.scale);
        let widget = AccessoryWidget::open(
            &self.gfx,
            screen,
            anchor_x,
            bar_bottom,
            scale,
            crate::appearance::accessories(),
            self.detailed.accessories.clone(),
            devices,
        )?;
        self.accessory_widget = Some(widget);
        Ok(())
    }

    pub(super) fn sync_accessory_widget(&mut self) -> Result<()> {
        if !self.config.menu_bar
            || !self.config.accessory_battery
            || !self.config.accessory_widget_on_click
            || !self.detailed.accessories.open_widget_on_click
        {
            self.accessory_widget = None;
            return Ok(());
        }
        let devices = self
            .menubar
            .as_ref()
            .map_or_else(Vec::new, |bar| bar.all_accessory_devices());
        let look = crate::appearance::accessories();
        let cfg = self.detailed.accessories.clone();
        if let Some(widget) = &mut self.accessory_widget {
            widget.look = look;
            widget.cfg = cfg;
            widget.devices = devices;
            widget.rebuild(&self.gfx)?;
        }
        Ok(())
    }

    pub(super) fn accessory_widget_event(&mut self, hwnd: HWND, raw: isize) -> Result<()> {
        if !self
            .accessory_widget
            .as_ref()
            .is_some_and(|w| w.hwnd() == hwnd)
        {
            return Ok(());
        }
        if let DecodedEvent::Close | DecodedEvent::CloseAll = crate::start_menu::decode_event(raw) {
            self.accessory_widget = None;
        }
        Ok(())
    }

    pub(super) fn toggle_hidden_icons(
        &mut self,
        screen: RECT,
        anchor_x: i32,
        bar_bottom: i32,
        system_anchor: (i32, i32),
        promoted: crate::tray::Snapshot,
    ) -> Result<()> {
        if self.hidden_icons.take().is_some() {
            return Ok(());
        }
        if !self.config.menu_bar {
            return Ok(());
        }
        self.dismiss_floating_panels(false);
        let scale = monitor_at(POINT {
            x: anchor_x,
            y: bar_bottom.saturating_sub(4),
        })
        .map_or(1.0, |m| m.scale);
        let icons = crate::tray::hidden_icons_snapshot(&promoted);
        let widget = crate::hidden_icons::HiddenIconsWidget::open(
            &self.gfx,
            screen,
            anchor_x,
            bar_bottom,
            system_anchor,
            scale,
            crate::appearance::menu_bar(),
            icons,
        )?;
        self.hidden_icons = Some(widget);
        Ok(())
    }

    pub(super) fn hidden_icons_event(&mut self, hwnd: HWND, raw: isize) -> Result<Option<Outside>> {
        if !self.hidden_icons.as_ref().is_some_and(|w| w.hwnd() == hwnd) {
            return Ok(None);
        }
        match crate::hidden_icons::decode(raw) {
            DecodedEvent::Close | DecodedEvent::CloseAll => {
                self.hidden_icons = None;
            }
            DecodedEvent::Press(point) => {
                if let Some(widget) = &mut self.hidden_icons {
                    widget.handle_press(point);
                }
            }
            DecodedEvent::Release(point) => {
                let action = self
                    .hidden_icons
                    .as_mut()
                    .and_then(|w| w.handle_release(point));
                match action {
                    Some(crate::hidden_icons::HiddenIconAction::ActivateIcon(index)) => {
                        let hwnds = self
                            .hidden_icons
                            .as_ref()
                            .and_then(|w| w.icons.get(index))
                            .map(|icon| icon.hwnds.clone())
                            .unwrap_or_default();
                        let sys_anchor = self
                            .hidden_icons
                            .as_ref()
                            .map_or((0, 0), |w| w.system_anchor);
                        self.hidden_icons = None;
                        if !hwnds.is_empty() {
                            return Ok(Some(Outside::Activate(hwnds)));
                        }
                        muelle_shell::launcher::toggle_hidden_icons(sys_anchor);
                    }
                    Some(crate::hidden_icons::HiddenIconAction::OpenSystemOverflow) => {
                        let sys_anchor = self
                            .hidden_icons
                            .as_ref()
                            .map_or((0, 0), |w| w.system_anchor);
                        self.hidden_icons = None;
                        muelle_shell::launcher::toggle_hidden_icons(sys_anchor);
                    }
                    Some(crate::hidden_icons::HiddenIconAction::OpenSettings) => {
                        self.hidden_icons = None;
                        return Ok(Some(Outside::Open("ms-settings:taskbar".into())));
                    }
                    Some(crate::hidden_icons::HiddenIconAction::DismissEmpty) => {
                        self.hidden_icons = None;
                    }
                    None => {}
                }
            }
            _ => {}
        }
        Ok(None)
    }
}
