//! Redesigned Muelle Control Center (Quick Settings), replacing Windows' native
//! Quick Settings flyout with Muelle glass surfaces, optional separated Now Playing
//! media card above, Sound Output switcher, Project mode selector, and Accessibility menu.

use std::{sync::Arc, thread};

use anyhow::Result;
use muelle_config::ControlCenterDetailedConfig;
use muelle_shell::{
    control_center::{self as cc, ProjectMode, QuickSettingsSnapshot},
    icons::IconImage,
    launcher,
    system::accent_color,
};
use windows::{
    UI::{
        Color,
        Composition::{ContainerVisual, Desktop::DesktopWindowTarget},
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Dwm::{DWMWA_USE_HOSTBACKDROPBRUSH, DwmSetWindowAttribute},
        System::{LibraryLoader::GetModuleHandleW, WinRT::Composition::ICompositorDesktopInterop},
        UI::{
            Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetForegroundWindow,
                HWND_TOPMOST, MA_NOACTIVATE, RegisterClassW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
                SWP_SHOWWINDOW, SetForegroundWindow, SetWindowPos, ShowWindow, WA_INACTIVE,
                WM_ACTIVATE, WM_APP, WM_CAPTURECHANGED, WM_CLOSE, WM_KEYDOWN, WM_LBUTTONDOWN,
                WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL,
                WM_RBUTTONDOWN, WM_SETCURSOR, WNDCLASSW, WS_EX_NOACTIVATE,
                WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{BOOL, Interface, w},
};
use windows_numerics::{Vector2, Vector3};

use crate::{
    appearance::Look,
    cursor::{HoverCursor, handle_set_cursor, set_zones},
    gfx::{Gfx, Ink},
    media::Control as MediaControl,
    scene::Theme,
    start_menu::{
        ACTION_CLOSE, ACTION_PRESS_FLAG, DecodedEvent, add_rounded_box, add_sprite, contains,
        decode_event, is_dark_rgb, post_window_event, rect_f,
    },
    strings,
};

pub(crate) const POPUP_EVENT: u32 = WM_APP + 135;
pub(crate) const SNAPSHOT_READY: u32 = WM_APP + 136;

static LAST_WIFI_AVAILABLE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static LAST_BT_AVAILABLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

const ACTION_MOVE_FLAG: isize = 0x5_0000_0000;
const SCREEN_MARGIN: f32 = 12.0;
const BAR_GAP: f32 = 8.0;
const CARD_GAP: f32 = 10.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaCardInfo {
    pub title: String,
    pub artist: String,
    pub source_name: String,
    pub playing: bool,
    pub art: Option<Arc<IconImage>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ControlPage {
    #[default]
    Main,
    SoundOutput,
    Project,
    Accessibility,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControlAction {
    MediaPrev,
    MediaPlayPause,
    MediaNext,
    ToggleWifi,
    ToggleBluetooth,
    ToggleNightLight,
    ToggleEnergySaver,
    ToggleLiveCaptions,
    ToggleNearbySharing,
    OpenProjectPage,
    OpenAccessibilityPage,
    OpenSoundOutputPage,
    BackToMain,
    ToggleMute,
    SetVolume(u8),
    SelectAudioOutput(String),
    SelectProjectMode(ProjectMode),
    OpenWirelessDisplay,
    ToggleMagnifier,
    ToggleNarrator,
    ToggleColorFilters,
    ToggleMonoAudio,
    OpenHighContrast,
    OpenMoreAccessibility,
    OpenSettings,
}

#[derive(Clone, Debug)]
struct HitZone {
    rect: RECT,
    action: ControlAction,
}

#[derive(Clone, Debug)]
pub struct ControlLayout {
    pub bounds: RECT,
    pub width: f32,
    pub media_card: Option<RECT>,
    pub media_prev: Option<RECT>,
    pub media_play: Option<RECT>,
    pub media_next: Option<RECT>,
    pub main_card: RECT,
    pub back_btn: Option<RECT>,
    pub tiles: Vec<(RECT, QuickTileKind)>,
    pub volume_row: Option<VolumeWidgets>,
    pub sub_rows: Vec<(RECT, ControlAction)>,
    pub settings_btn: Option<RECT>,
    hits: Vec<HitZone>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuickTileKind {
    Wifi,
    Bluetooth,
    NightLight,
    EnergySaver,
    LiveCaptions,
    NearbySharing,
    Project,
    Accessibility,
}

#[derive(Clone, Copy, Debug)]
pub struct VolumeWidgets {
    pub mute_btn: RECT,
    pub track_rect: RECT,
    pub output_btn: Option<RECT>,
}

impl ControlLayout {
    #[cfg(test)]
    #[must_use]
    pub fn compute(
        screen: RECT,
        bar_rect: RECT,
        scale: f32,
        cfg: &ControlCenterDetailedConfig,
        page: ControlPage,
        has_media: bool,
        audio_count: usize,
    ) -> Self {
        Self::compute_with_radios(
            screen,
            bar_rect,
            scale,
            cfg,
            page,
            has_media,
            audio_count,
            true,
            true,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Hardware-aware Control Center layout filters Wi-Fi and Bluetooth tiles when absent"
    )]
    #[must_use]
    pub fn compute_with_radios(
        screen: RECT,
        bar_rect: RECT,
        scale: f32,
        cfg: &ControlCenterDetailedConfig,
        page: ControlPage,
        has_media: bool,
        audio_count: usize,
        wifi_available: bool,
        bluetooth_available: bool,
    ) -> Self {
        let px = |v: f32| (v * scale).round();
        let w = px(cfg.width_px).min((screen.right - screen.left - 24).max(280) as f32);
        let pad = px(14.0);
        let gap = px(8.0);
        let mut y = 0.0f32;
        let mut hits = Vec::new();

        // Optional separated media card right above main control card
        let (media_card, media_prev, media_play, media_next) = if cfg.show_media_card && has_media {
            let mh = px(112.0);
            let card = rect_f(0.0, y, w, mh);
            let btn_s = px(32.0);
            let btn_y = y + mh - btn_s - px(12.0);
            let cx = w * 0.5;
            let play = rect_f(cx - btn_s * 0.5, btn_y, btn_s, btn_s);
            let prev = rect_f(play.left as f32 - btn_s - px(18.0), btn_y, btn_s, btn_s);
            let next = rect_f(play.right as f32 + px(18.0), btn_y, btn_s, btn_s);
            hits.push(HitZone {
                rect: prev,
                action: ControlAction::MediaPrev,
            });
            hits.push(HitZone {
                rect: play,
                action: ControlAction::MediaPlayPause,
            });
            hits.push(HitZone {
                rect: next,
                action: ControlAction::MediaNext,
            });
            y += mh + px(CARD_GAP);
            (Some(card), Some(prev), Some(play), Some(next))
        } else {
            (None, None, None, None)
        };

        let main_top = y;
        let mut cy = main_top + pad;
        let mut back_btn = None;
        let mut tiles = Vec::new();
        let mut volume_row = None;
        let mut sub_rows = Vec::new();
        let mut settings_btn = None;

        match page {
            ControlPage::Main => {
                let mut active_kinds = Vec::new();
                if cfg.show_accessibility {
                    active_kinds.push(QuickTileKind::Accessibility);
                }
                if cfg.show_energy_saver {
                    active_kinds.push(QuickTileKind::EnergySaver);
                }
                if cfg.show_live_captions {
                    active_kinds.push(QuickTileKind::LiveCaptions);
                }
                if cfg.show_night_light {
                    active_kinds.push(QuickTileKind::NightLight);
                }
                if cfg.show_nearby_sharing {
                    active_kinds.push(QuickTileKind::NearbySharing);
                }
                if cfg.show_project {
                    active_kinds.push(QuickTileKind::Project);
                }
                if cfg.show_wifi && wifi_available {
                    active_kinds.push(QuickTileKind::Wifi);
                }
                if cfg.show_bluetooth && bluetooth_available {
                    active_kinds.push(QuickTileKind::Bluetooth);
                }

                if !active_kinds.is_empty() {
                    let cols = 3usize;
                    let tile_w = (w - 2.0 * pad - (cols as f32 - 1.0) * gap) / cols as f32;
                    let tile_h = px(64.0);
                    for (idx, kind) in active_kinds.iter().enumerate() {
                        let col = idx % cols;
                        let row = idx / cols;
                        let tx = pad + col as f32 * (tile_w + gap);
                        let ty = cy + row as f32 * (tile_h + gap);
                        let rect = rect_f(tx, ty, tile_w, tile_h);
                        let action = match kind {
                            QuickTileKind::Wifi => ControlAction::ToggleWifi,
                            QuickTileKind::Bluetooth => ControlAction::ToggleBluetooth,
                            QuickTileKind::NightLight => ControlAction::ToggleNightLight,
                            QuickTileKind::EnergySaver => ControlAction::ToggleEnergySaver,
                            QuickTileKind::LiveCaptions => ControlAction::ToggleLiveCaptions,
                            QuickTileKind::NearbySharing => ControlAction::ToggleNearbySharing,
                            QuickTileKind::Project => ControlAction::OpenProjectPage,
                            QuickTileKind::Accessibility => ControlAction::OpenAccessibilityPage,
                        };
                        tiles.push((rect, *kind));
                        hits.push(HitZone { rect, action });
                    }
                    let rows = active_kinds.len().div_ceil(cols);
                    cy += rows as f32 * tile_h + rows.saturating_sub(1) as f32 * gap + px(14.0);
                }

                if cfg.show_volume_slider {
                    let row_h = px(34.0);
                    let mute_btn = rect_f(pad, cy + px(2.0), px(30.0), px(30.0));
                    let output_btn = cfg
                        .show_sound_output
                        .then(|| rect_f(w - pad - px(32.0), cy + px(2.0), px(32.0), px(30.0)));
                    let track_left = mute_btn.right as f32 + px(8.0);
                    let track_right = output_btn.map_or(w - pad, |r| r.left as f32 - px(8.0));
                    let track_rect =
                        rect_f(track_left, cy, (track_right - track_left).max(60.0), row_h);
                    hits.push(HitZone {
                        rect: mute_btn,
                        action: ControlAction::ToggleMute,
                    });
                    if let Some(btn) = output_btn {
                        hits.push(HitZone {
                            rect: btn,
                            action: ControlAction::OpenSoundOutputPage,
                        });
                    }
                    volume_row = Some(VolumeWidgets {
                        mute_btn,
                        track_rect,
                        output_btn,
                    });
                    cy += row_h + px(10.0);
                }

                let footer_h = px(32.0);
                let gear = rect_f(w - pad - px(28.0), cy + px(2.0), px(28.0), px(28.0));
                hits.push(HitZone {
                    rect: gear,
                    action: ControlAction::OpenSettings,
                });
                settings_btn = Some(gear);
                cy += footer_h + px(4.0);
            }
            ControlPage::SoundOutput => {
                let hdr_h = px(34.0);
                let back = rect_f(pad, cy, px(30.0), px(30.0));
                hits.push(HitZone {
                    rect: back,
                    action: ControlAction::BackToMain,
                });
                back_btn = Some(back);
                cy += hdr_h + px(8.0);

                let rows = audio_count.clamp(1, 6);
                let rh = px(38.0);
                for i in 0..rows {
                    let rect = rect_f(pad, cy, w - 2.0 * pad, rh);
                    sub_rows.push((rect, ControlAction::SelectAudioOutput(i.to_string())));
                    cy += rh + px(6.0);
                }
                cy += px(4.0);
            }
            ControlPage::Project => {
                let hdr_h = px(34.0);
                let back = rect_f(pad, cy, px(30.0), px(30.0));
                hits.push(HitZone {
                    rect: back,
                    action: ControlAction::BackToMain,
                });
                back_btn = Some(back);
                cy += hdr_h + px(8.0);

                let modes = [
                    ControlAction::SelectProjectMode(ProjectMode::Internal),
                    ControlAction::SelectProjectMode(ProjectMode::Clone),
                    ControlAction::SelectProjectMode(ProjectMode::Extend),
                    ControlAction::SelectProjectMode(ProjectMode::External),
                    ControlAction::OpenWirelessDisplay,
                ];
                let rh = px(38.0);
                for action in modes {
                    let rect = rect_f(pad, cy, w - 2.0 * pad, rh);
                    hits.push(HitZone {
                        rect,
                        action: action.clone(),
                    });
                    sub_rows.push((rect, action));
                    cy += rh + px(6.0);
                }
                cy += px(4.0);
            }
            ControlPage::Accessibility => {
                let hdr_h = px(34.0);
                let back = rect_f(pad, cy, px(30.0), px(30.0));
                hits.push(HitZone {
                    rect: back,
                    action: ControlAction::BackToMain,
                });
                back_btn = Some(back);
                cy += hdr_h + px(8.0);

                let actions = [
                    ControlAction::ToggleMagnifier,
                    ControlAction::ToggleNarrator,
                    ControlAction::ToggleColorFilters,
                    ControlAction::ToggleMonoAudio,
                    ControlAction::OpenHighContrast,
                    ControlAction::OpenMoreAccessibility,
                ];
                let rh = px(36.0);
                for action in actions {
                    let rect = rect_f(pad, cy, w - 2.0 * pad, rh);
                    hits.push(HitZone {
                        rect,
                        action: action.clone(),
                    });
                    sub_rows.push((rect, action));
                    cy += rh + px(6.0);
                }
                cy += px(4.0);
            }
        }

        let main_h = (cy - main_top).max(px(140.0));
        let main_card = rect_f(0.0, main_top, w, main_h);
        let total_h = main_top + main_h;

        let margin = px(SCREEN_MARGIN) as i32;
        let width_i = w.round() as i32;
        let height_i = total_h.round() as i32;
        let left = (screen.right - width_i - margin).clamp(
            screen.left + margin,
            (screen.right - margin - width_i).max(screen.left),
        );
        let top = (bar_rect.bottom + px(BAR_GAP) as i32).clamp(
            screen.top + margin,
            (screen.bottom - margin - height_i).max(screen.top + margin),
        );

        Self {
            bounds: RECT {
                left,
                top,
                right: left + width_i,
                bottom: top + height_i,
            },
            width: w,
            media_card,
            media_prev,
            media_play,
            media_next,
            main_card,
            back_btn,
            tiles,
            volume_row,
            sub_rows,
            settings_btn,
            hits,
        }
    }

    #[must_use]
    pub fn hit_volume(&self, point: POINT) -> Option<u8> {
        let vr = self.volume_row?;
        let r = vr.track_rect;
        let expanded = RECT {
            left: r.left - 4,
            right: r.right + 4,
            ..r
        };
        if !contains(expanded, point) {
            return None;
        }
        let span = (r.right - r.left).max(1) as f32;
        let frac = ((point.x - r.left) as f32 / span).clamp(0.0, 1.0);
        Some((frac * 100.0).round() as u8)
    }

    #[must_use]
    pub fn hit(&self, point: POINT, devices: &[cc::AudioOutputDevice]) -> Option<ControlAction> {
        if let Some(pct) = self.hit_volume(point) {
            return Some(ControlAction::SetVolume(pct));
        }
        for (idx, (rect, action)) in self.sub_rows.iter().enumerate() {
            if contains(*rect, point) {
                if let ControlAction::SelectAudioOutput(_) = action {
                    return devices
                        .get(idx)
                        .map(|d| ControlAction::SelectAudioOutput(d.id.clone()));
                }
                return Some(action.clone());
            }
        }
        for zone in &self.hits {
            if contains(zone.rect, point) {
                return Some(zone.action.clone());
            }
        }
        None
    }
}

pub struct ControlCenter {
    hwnd: HWND,
    target: DesktopWindowTarget,
    pub screen: RECT,
    pub bar_rect: RECT,
    pub scale: f32,
    pub look: Look,
    pub cfg: ControlCenterDetailedConfig,
    pub page: ControlPage,
    pub media: Option<MediaCardInfo>,
    pub wifi_on: bool,
    pub bluetooth_on: bool,
    pub volume_percent: u8,
    pub volume_muted: bool,
    pub battery_text: Option<String>,
    pub snapshot: QuickSettingsSnapshot,
    pub project_mode: Option<ProjectMode>,
    pressed: Option<ControlAction>,
    dragging_volume: bool,
    layout: ControlLayout,
}

impl ControlCenter {
    #[expect(
        clippy::too_many_arguments,
        reason = "Opening Control Center supplies monitor placement, theme look, detailed config, status, and initial media card"
    )]
    pub fn open(
        gfx: &Gfx,
        screen: RECT,
        bar_rect: RECT,
        scale: f32,
        look: Look,
        cfg: ControlCenterDetailedConfig,
        media: Option<MediaCardInfo>,
        wifi_on: bool,
        bluetooth_on: bool,
        volume_percent: u8,
        volume_muted: bool,
        battery_text: Option<String>,
    ) -> Result<Self> {
        let initial_wifi = LAST_WIFI_AVAILABLE.load(std::sync::atomic::Ordering::Relaxed);
        let initial_bt = LAST_BT_AVAILABLE.load(std::sync::atomic::Ordering::Relaxed);
        let layout = ControlLayout::compute_with_radios(
            screen,
            bar_rect,
            scale,
            &cfg,
            ControlPage::Main,
            media.is_some(),
            0,
            initial_wifi,
            initial_bt,
        );
        let hwnd = create_cc_window(layout.bounds)?;
        let target = unsafe {
            let enable = BOOL::from(true);
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_HOSTBACKDROPBRUSH,
                (&raw const enable).cast(),
                size_of::<BOOL>() as u32,
            );
            gfx.compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)?
        };
        let mut center = Self {
            hwnd,
            target,
            screen,
            bar_rect,
            scale,
            look,
            cfg,
            page: ControlPage::Main,
            media,
            wifi_on,
            bluetooth_on,
            volume_percent,
            volume_muted,
            battery_text,
            snapshot: QuickSettingsSnapshot {
                wifi_available: initial_wifi,
                bluetooth_available: initial_bt,
                ..QuickSettingsSnapshot::default()
            },
            project_mode: None,
            pressed: None,
            dragging_volume: false,
            layout,
        };
        center.rebuild(gfx)?;
        center.show();
        spawn_snapshot_read(hwnd);
        Ok(center)
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    fn show(&self) {
        launcher::allow_foreground();
        // SAFETY: Shows Control Center without idle SetCapture so Dock remains directly clickable.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            let _ = SetForegroundWindow(self.hwnd);
            if GetForegroundWindow() == self.hwnd {
                let _ = SetFocus(Some(self.hwnd));
            }
        }
    }

    pub fn refresh_backdrops(&self, gfx: &Gfx) -> Result<()> {
        gfx.refresh_backdrops(&self.target.Root()?.cast()?)?;
        Ok(())
    }

    pub fn set_snapshot(&mut self, gfx: &Gfx, snap: QuickSettingsSnapshot) -> Result<()> {
        LAST_WIFI_AVAILABLE.store(snap.wifi_available, std::sync::atomic::Ordering::Relaxed);
        LAST_BT_AVAILABLE.store(
            snap.bluetooth_available,
            std::sync::atomic::Ordering::Relaxed,
        );
        self.snapshot = snap;
        self.rebuild(gfx)
    }

    pub fn set_volume_state(&mut self, gfx: &Gfx, percent: u8, muted: bool) -> Result<()> {
        if self.volume_percent != percent || self.volume_muted != muted {
            self.volume_percent = percent;
            self.volume_muted = muted;
            self.rebuild(gfx)?;
        }
        Ok(())
    }

    pub fn set_page(&mut self, gfx: &Gfx, page: ControlPage) -> Result<()> {
        if self.page != page {
            self.page = page;
            self.rebuild(gfx)?;
            spawn_snapshot_read(self.hwnd);
        }
        Ok(())
    }

    pub fn rebuild(&mut self, gfx: &Gfx) -> Result<()> {
        let next = ControlLayout::compute_with_radios(
            self.screen,
            self.bar_rect,
            self.scale,
            &self.cfg,
            self.page,
            self.media.is_some(),
            self.snapshot.audio_outputs.len(),
            self.snapshot.wifi_available,
            self.snapshot.bluetooth_available,
        );
        if self.layout.bounds != next.bounds {
            let b = next.bounds;
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    b.left,
                    b.top,
                    b.right - b.left,
                    b.bottom - b.top,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }
        self.layout = next;
        let root = self.build_visuals(gfx)?;
        self.target.SetRoot(&root)?;
        self.register_cursors();
        Ok(())
    }

    fn register_cursors(&self) {
        let mut zones = Vec::new();
        for z in &self.layout.hits {
            zones.push((z.rect, HoverCursor::Hand));
        }
        if let Some(vr) = self.layout.volume_row {
            zones.push((vr.track_rect, HoverCursor::Hand));
            zones.push((vr.mute_btn, HoverCursor::Hand));
        }
        if let Some(r) = self.layout.back_btn {
            zones.push((r, HoverCursor::Hand));
        }
        if let Some(r) = self.layout.settings_btn {
            zones.push((r, HoverCursor::Hand));
        }
        if let Some(r) = self.layout.media_prev {
            zones.push((r, HoverCursor::Hand));
        }
        if let Some(r) = self.layout.media_play {
            zones.push((r, HoverCursor::Hand));
        }
        if let Some(r) = self.layout.media_next {
            zones.push((r, HoverCursor::Hand));
        }
        for &(r, _) in &self.layout.tiles {
            zones.push((r, HoverCursor::Hand));
        }
        for &(r, _) in &self.layout.sub_rows {
            zones.push((r, HoverCursor::Hand));
        }
        set_zones(self.hwnd, zones);
    }

    pub fn handle_press(&mut self, point: POINT) -> Option<u8> {
        if let Some(pct) = self.layout.hit_volume(point) {
            self.dragging_volume = true;
            return Some(pct);
        }
        self.dragging_volume = false;
        self.pressed = self.layout.hit(point, &self.snapshot.audio_outputs);
        None
    }

    pub fn handle_move(&self, point: POINT) -> Option<u8> {
        if self.dragging_volume {
            self.layout.hit_volume(point)
        } else {
            None
        }
    }

    pub fn handle_release(&mut self, point: POINT) -> Option<ControlAction> {
        if self.dragging_volume {
            self.dragging_volume = false;
            return None;
        }
        let pressed = self.pressed.take()?;
        let current = self.layout.hit(point, &self.snapshot.audio_outputs)?;
        (current == pressed).then_some(pressed)
    }

    pub fn refresh_async(&self) {
        spawn_snapshot_read(self.hwnd);
    }

    fn build_visuals(&self, gfx: &Gfx) -> Result<ContainerVisual> {
        let c = &gfx.compositor;
        let root = c.CreateContainerVisual()?;
        let layers = root.Children()?;
        let theme = Theme::new(self.look);
        let ink = if theme.light { Ink::Dark } else { Ink::Light };
        let px = |v: f32| (v * self.scale).round();
        let t = strings::text();
        let accent = accent_color().unwrap_or(if theme.light {
            [0, 103, 192]
        } else {
            [96, 205, 255]
        });
        let accent_rgba = Color {
            A: 240,
            R: accent[0],
            G: accent[1],
            B: accent[2],
        };
        let accent_ink = if is_dark_rgb(accent) {
            Ink::Light
        } else {
            Ink::Dark
        };
        let tile_fill = if theme.light {
            Color {
                A: 20,
                R: 18,
                G: 22,
                B: 28,
            }
        } else {
            Color {
                A: 24,
                R: 255,
                G: 255,
                B: 255,
            }
        };
        let track_bg = if theme.light {
            Color {
                A: 36,
                R: 0,
                G: 0,
                B: 0,
            }
        } else {
            Color {
                A: 42,
                R: 255,
                G: 255,
                B: 255,
            }
        };
        let radius = px(self.cfg.corner_radius_px);

        // 1. Optional separated Media card floating directly above main card
        if let (Some(mc), Some(media)) = (self.layout.media_card, &self.media) {
            let panel = theme.panel(
                gfx,
                Vector2 {
                    X: (mc.right - mc.left) as f32,
                    Y: (mc.bottom - mc.top) as f32,
                },
                radius,
                self.scale,
            )?;
            panel.SetOffset(Vector3 {
                X: mc.left as f32,
                Y: mc.top as f32,
                Z: 0.0,
            })?;
            layers.InsertAtTop(&panel)?;

            let pad = px(14.0);
            let sb = gfx.text_brush_fitted(
                &media.source_name,
                self.scale,
                11.0,
                true,
                ink,
                (mc.right - mc.left) as f32 - px(80.0),
            )?;
            add_sprite(
                c,
                &layers,
                &sb.brush,
                (mc.left as f32 + pad, mc.top as f32 + px(11.0)),
                (sb.width, sb.height),
                0.76,
            )?;

            let art_s = px(44.0);
            let art_x = mc.right as f32 - pad - art_s;
            let art_y = mc.top as f32 + px(12.0);
            if let Some(art) = &media.art {
                let brush = gfx.icon_brush(art, art_s as u32)?;
                add_sprite(c, &layers, &brush, (art_x, art_y), (art_s, art_s), 0.96)?;
            } else {
                add_rounded_box(
                    c,
                    &layers,
                    rect_f(art_x, art_y, art_s, art_s),
                    px(10.0),
                    tile_fill,
                )?;
                let note = gfx.glyph_brush(&[('\u{E8D6}', 0.8)], self.scale, ink)?;
                add_sprite(
                    c,
                    &layers,
                    &note.brush,
                    (
                        art_x + (art_s - note.width) * 0.5,
                        art_y + (art_s - note.height) * 0.5,
                    ),
                    (note.width, note.height),
                    0.8,
                )?;
            }

            let text_w = (art_x - (mc.left as f32 + pad) - px(10.0)).max(80.0);
            let tb = gfx.text_brush_fitted(&media.title, self.scale, 13.0, true, ink, text_w)?;
            add_sprite(
                c,
                &layers,
                &tb.brush,
                (mc.left as f32 + pad, mc.top as f32 + px(28.0)),
                (tb.width, tb.height),
                0.96,
            )?;
            let ab = gfx.text_brush_fitted(&media.artist, self.scale, 11.5, false, ink, text_w)?;
            add_sprite(
                c,
                &layers,
                &ab.brush,
                (mc.left as f32 + pad, mc.top as f32 + px(46.0)),
                (ab.width, ab.height),
                0.70,
            )?;

            let controls = [
                (self.layout.media_prev, '\u{E892}'),
                (
                    self.layout.media_play,
                    if media.playing {
                        '\u{E769}'
                    } else {
                        '\u{E768}'
                    },
                ),
                (self.layout.media_next, '\u{E893}'),
            ];
            for (rect_opt, glyph) in controls {
                if let Some(r) = rect_opt {
                    let gb = gfx.glyph_brush(&[(glyph, 0.92)], self.scale, ink)?;
                    let rw = (r.right - r.left) as f32;
                    let rh = (r.bottom - r.top) as f32;
                    add_sprite(
                        c,
                        &layers,
                        &gb.brush,
                        (
                            r.left as f32 + (rw - gb.width) * 0.5,
                            r.top as f32 + (rh - gb.height) * 0.5,
                        ),
                        (gb.width, gb.height),
                        0.92,
                    )?;
                }
            }
        }

        // 2. Main Control Center glass card
        let main = self.layout.main_card;
        let main_glass = theme.panel(
            gfx,
            Vector2 {
                X: (main.right - main.left) as f32,
                Y: (main.bottom - main.top) as f32,
            },
            radius,
            self.scale,
        )?;
        main_glass.SetOffset(Vector3 {
            X: main.left as f32,
            Y: main.top as f32,
            Z: 0.0,
        })?;
        layers.InsertAtTop(&main_glass)?;

        let pad = px(14.0);
        match self.page {
            ControlPage::Main => {
                for (rect, kind) in &self.layout.tiles {
                    let (icon, label, active, has_sub) = match kind {
                        QuickTileKind::Wifi => ('\u{E701}', t.cc_wifi, self.wifi_on, false),
                        QuickTileKind::Bluetooth => {
                            ('\u{E702}', t.cc_bluetooth, self.bluetooth_on, false)
                        }
                        QuickTileKind::NightLight => (
                            '\u{E708}',
                            t.cc_night_light,
                            self.snapshot.night_light_on,
                            false,
                        ),
                        QuickTileKind::EnergySaver => (
                            '\u{EC48}',
                            t.cc_energy_saver,
                            self.snapshot.energy_saver_on,
                            false,
                        ),
                        QuickTileKind::LiveCaptions => (
                            '\u{E7F1}',
                            t.cc_live_captions,
                            self.snapshot.live_captions_on,
                            false,
                        ),
                        QuickTileKind::NearbySharing => (
                            '\u{E72D}',
                            t.cc_nearby_sharing,
                            self.snapshot.nearby_sharing_on,
                            false,
                        ),
                        QuickTileKind::Project => {
                            ('\u{EC15}', t.cc_project, self.project_mode.is_some(), true)
                        }
                        QuickTileKind::Accessibility => (
                            '\u{E776}',
                            t.cc_accessibility,
                            self.snapshot.magnifier_on
                                || self.snapshot.narrator_on
                                || self.snapshot.color_filters_on
                                || self.snapshot.high_contrast_on,
                            true,
                        ),
                    };
                    let fill = if active { accent_rgba } else { tile_fill };
                    let t_ink = if active { accent_ink } else { ink };
                    add_rounded_box(c, &layers, *rect, px(12.0), fill)?;
                    let rw = (rect.right - rect.left) as f32;
                    let rh = (rect.bottom - rect.top) as f32;
                    let ib = gfx.glyph_brush(&[(icon, 1.0)], self.scale, t_ink)?;
                    add_sprite(
                        c,
                        &layers,
                        &ib.brush,
                        (
                            rect.left as f32 + (rw - ib.width) * 0.5,
                            rect.top as f32 + px(11.0),
                        ),
                        (ib.width, ib.height),
                        0.96,
                    )?;
                    if has_sub {
                        let chev = gfx.text_brush_sized("›", self.scale, 13.0, true, t_ink)?;
                        add_sprite(
                            c,
                            &layers,
                            &chev.brush,
                            (
                                rect.right as f32 - chev.width - px(9.0),
                                rect.top as f32 + px(8.0),
                            ),
                            (chev.width, chev.height),
                            0.72,
                        )?;
                    }
                    let lb = gfx.text_brush_fitted(
                        label,
                        self.scale,
                        10.8,
                        false,
                        t_ink,
                        (rw - px(10.0)).max(24.0),
                    )?;
                    add_sprite(
                        c,
                        &layers,
                        &lb.brush,
                        (
                            rect.left as f32 + (rw - lb.width) * 0.5,
                            rect.top as f32 + rh - lb.height - px(8.0),
                        ),
                        (lb.width, lb.height),
                        0.92,
                    )?;
                }

                if let Some(vr) = self.layout.volume_row {
                    let mute_glyph = if self.volume_muted || self.volume_percent == 0 {
                        '\u{E74F}'
                    } else {
                        '\u{E995}'
                    };
                    let mg = gfx.glyph_brush(&[(mute_glyph, 0.9)], self.scale, ink)?;
                    let mw = (vr.mute_btn.right - vr.mute_btn.left) as f32;
                    let mh = (vr.mute_btn.bottom - vr.mute_btn.top) as f32;
                    add_sprite(
                        c,
                        &layers,
                        &mg.brush,
                        (
                            vr.mute_btn.left as f32 + (mw - mg.width) * 0.5,
                            vr.mute_btn.top as f32 + (mh - mg.height) * 0.5,
                        ),
                        (mg.width, mg.height),
                        0.90,
                    )?;

                    let tr = vr.track_rect;
                    let tw = (tr.right - tr.left) as f32;
                    let th = px(5.0);
                    let ty = tr.top as f32 + ((tr.bottom - tr.top) as f32 - th) * 0.5;
                    add_rounded_box(
                        c,
                        &layers,
                        rect_f(tr.left as f32, ty, tw, th),
                        th * 0.5,
                        track_bg,
                    )?;
                    let frac = if self.volume_muted {
                        0.0
                    } else {
                        f32::from(self.volume_percent.min(100)) / 100.0
                    };
                    let fill_w = (tw * frac).max(px(10.0)).min(tw);
                    add_rounded_box(
                        c,
                        &layers,
                        rect_f(tr.left as f32, ty, fill_w, th),
                        th * 0.5,
                        accent_rgba,
                    )?;
                    let knob_s = px(14.0);
                    let kx = (tr.left as f32 + tw * frac - knob_s * 0.5)
                        .clamp(tr.left as f32, tr.right as f32 - knob_s);
                    let ky = tr.top as f32 + ((tr.bottom - tr.top) as f32 - knob_s) * 0.5;
                    add_rounded_box(
                        c,
                        &layers,
                        rect_f(kx, ky, knob_s, knob_s),
                        knob_s * 0.5,
                        Color {
                            A: 255,
                            R: 255,
                            G: 255,
                            B: 255,
                        },
                    )?;

                    if let Some(out) = vr.output_btn {
                        add_rounded_box(c, &layers, out, px(8.0), tile_fill)?;
                        let og = gfx.glyph_brush(&[('\u{E7F5}', 0.85)], self.scale, ink)?;
                        let ow = (out.right - out.left) as f32;
                        let oh = (out.bottom - out.top) as f32;
                        add_sprite(
                            c,
                            &layers,
                            &og.brush,
                            (
                                out.left as f32 + (ow - og.width) * 0.5,
                                out.top as f32 + (oh - og.height) * 0.5,
                            ),
                            (og.width, og.height),
                            0.88,
                        )?;
                    }
                }

                if let Some(gear) = self.layout.settings_btn {
                    let info = self.battery_text.as_deref().unwrap_or(t.cc_title);
                    let ib = gfx.text_brush_fitted(
                        info,
                        self.scale,
                        11.5,
                        false,
                        ink,
                        (gear.left as f32 - (main.left as f32 + pad) - px(8.0)).max(60.0),
                    )?;
                    let gh = (gear.bottom - gear.top) as f32;
                    add_sprite(
                        c,
                        &layers,
                        &ib.brush,
                        (
                            main.left as f32 + pad,
                            gear.top as f32 + (gh - ib.height) * 0.5,
                        ),
                        (ib.width, ib.height),
                        0.72,
                    )?;
                    add_rounded_box(c, &layers, gear, px(8.0), tile_fill)?;
                    let gg = gfx.glyph_brush(&[('\u{E713}', 0.85)], self.scale, ink)?;
                    let gw = (gear.right - gear.left) as f32;
                    add_sprite(
                        c,
                        &layers,
                        &gg.brush,
                        (
                            gear.left as f32 + (gw - gg.width) * 0.5,
                            gear.top as f32 + (gh - gg.height) * 0.5,
                        ),
                        (gg.width, gg.height),
                        0.90,
                    )?;
                }
            }
            ControlPage::SoundOutput | ControlPage::Project | ControlPage::Accessibility => {
                if let Some(back) = self.layout.back_btn {
                    add_rounded_box(c, &layers, back, px(8.0), tile_fill)?;
                    let bg = gfx.glyph_brush(&[('\u{E72B}', 0.85)], self.scale, ink)?;
                    let bw = (back.right - back.left) as f32;
                    let bh = (back.bottom - back.top) as f32;
                    add_sprite(
                        c,
                        &layers,
                        &bg.brush,
                        (
                            back.left as f32 + (bw - bg.width) * 0.5,
                            back.top as f32 + (bh - bg.height) * 0.5,
                        ),
                        (bg.width, bg.height),
                        0.92,
                    )?;
                    let title = match self.page {
                        ControlPage::SoundOutput => t.cc_sound_output,
                        ControlPage::Project => t.cc_project,
                        ControlPage::Accessibility => t.cc_accessibility,
                        ControlPage::Main => "",
                    };
                    let tb = gfx.text_brush_fitted(
                        title,
                        self.scale,
                        13.5,
                        true,
                        ink,
                        (self.layout.width - (back.right as f32 + px(24.0))).max(80.0),
                    )?;
                    add_sprite(
                        c,
                        &layers,
                        &tb.brush,
                        (
                            back.right as f32 + px(10.0),
                            back.top as f32 + (bh - tb.height) * 0.5,
                        ),
                        (tb.width, tb.height),
                        0.96,
                    )?;
                }

                for (idx, (rect, action)) in self.layout.sub_rows.iter().enumerate() {
                    let (label, active, glyph) = match action {
                        ControlAction::SelectAudioOutput(_) => {
                            if let Some(dev) = self.snapshot.audio_outputs.get(idx) {
                                (
                                    dev.name.as_str(),
                                    dev.is_default,
                                    if dev.is_default {
                                        Some('\u{E73E}')
                                    } else {
                                        Some('\u{E7F5}')
                                    },
                                )
                            } else {
                                (t.cc_sound_output, false, None)
                            }
                        }
                        ControlAction::SelectProjectMode(mode) => {
                            let label = match mode {
                                ProjectMode::Internal => t.cc_proj_internal,
                                ProjectMode::Clone => t.cc_proj_clone,
                                ProjectMode::Extend => t.cc_proj_extend,
                                ProjectMode::External => t.cc_proj_external,
                            };
                            (label, self.project_mode == Some(*mode), Some('\u{EC15}'))
                        }
                        ControlAction::OpenWirelessDisplay => {
                            (t.cc_proj_wireless, false, Some('\u{E704}'))
                        }
                        ControlAction::ToggleMagnifier => (
                            t.cc_acc_magnifier,
                            self.snapshot.magnifier_on,
                            Some('\u{E721}'),
                        ),
                        ControlAction::ToggleNarrator => (
                            t.cc_acc_narrator,
                            self.snapshot.narrator_on,
                            Some('\u{EFA9}'),
                        ),
                        ControlAction::ToggleColorFilters => (
                            t.cc_acc_color_filters,
                            self.snapshot.color_filters_on,
                            Some('\u{E790}'),
                        ),
                        ControlAction::ToggleMonoAudio => (
                            t.cc_acc_mono_audio,
                            self.snapshot.mono_audio_on,
                            Some('\u{E767}'),
                        ),
                        ControlAction::OpenHighContrast => (
                            t.cc_acc_high_contrast,
                            self.snapshot.high_contrast_on,
                            Some('\u{E708}'),
                        ),
                        ControlAction::OpenMoreAccessibility => {
                            (t.cc_acc_more, false, Some('\u{E713}'))
                        }
                        _ => ("", false, None),
                    };
                    let fill = if active { accent_rgba } else { tile_fill };
                    let row_ink = if active { accent_ink } else { ink };
                    add_rounded_box(c, &layers, *rect, px(10.0), fill)?;
                    let rh = (rect.bottom - rect.top) as f32;
                    let mut tx = rect.left as f32 + px(12.0);
                    if let Some(glyph) = glyph {
                        let gb = gfx.glyph_brush(&[(glyph, 0.85)], self.scale, row_ink)?;
                        add_sprite(
                            c,
                            &layers,
                            &gb.brush,
                            (tx, rect.top as f32 + (rh - gb.height) * 0.5),
                            (gb.width, gb.height),
                            0.92,
                        )?;
                        tx += gb.width + px(10.0);
                    }
                    let lb = gfx.text_brush_fitted(
                        label,
                        self.scale,
                        12.2,
                        active,
                        row_ink,
                        (rect.right as f32 - tx - px(10.0)).max(60.0),
                    )?;
                    add_sprite(
                        c,
                        &layers,
                        &lb.brush,
                        (tx, rect.top as f32 + (rh - lb.height) * 0.5),
                        (lb.width, lb.height),
                        0.95,
                    )?;
                }
            }
        }

        Ok(root)
    }
}

impl Drop for ControlCenter {
    fn drop(&mut self) {
        crate::cursor::clear(self.hwnd);
        let _ = self
            .target
            .SetRoot(None::<&windows::UI::Composition::Visual>);
        let _ = self.target.Close();
        // SAFETY: Destroys Control Center popup owned by this struct.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

pub(crate) fn spawn_snapshot_read(popup_hwnd: HWND) {
    let source = popup_hwnd.0 as isize;
    thread::Builder::new()
        .name("muelle-cc-snapshot".into())
        .spawn(move || {
            let snap = cc::read_snapshot();
            let boxed = Box::into_raw(Box::new(snap)) as isize;
            post_window_event(SNAPSHOT_READY, HWND(source as *mut _), boxed);
        })
        .ok();
}

pub(crate) fn take_snapshot(ptr: isize) -> Option<QuickSettingsSnapshot> {
    if ptr == 0 {
        return None;
    }
    // SAFETY: Paired with Box::into_raw in `spawn_snapshot_read`.
    Some(unsafe { *Box::from_raw(ptr as *mut QuickSettingsSnapshot) })
}

pub(crate) fn media_control_for(action: &ControlAction) -> Option<MediaControl> {
    match action {
        ControlAction::MediaPrev => Some(MediaControl::Previous),
        ControlAction::MediaPlayPause => Some(MediaControl::PlayPause),
        ControlAction::MediaNext => Some(MediaControl::Next),
        _ => None,
    }
}

pub(crate) fn decode_cc_event(raw: isize) -> Option<DecodedControlEvent> {
    if raw >= ACTION_MOVE_FLAG {
        let val = raw - ACTION_MOVE_FLAG;
        let pt = POINT {
            x: (val as u32 & 0xffff) as i16 as i32,
            y: ((val as u32 >> 16) & 0xffff) as i16 as i32,
        };
        Some(DecodedControlEvent::Move(pt))
    } else {
        Some(DecodedControlEvent::Base(decode_event(raw)))
    }
}

pub(crate) enum DecodedControlEvent {
    Move(POINT),
    Base(DecodedEvent),
}

fn create_cc_window(bounds: RECT) -> Result<HWND> {
    static CLASS: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    // SAFETY: Registers one popup window class for Muelle Control Center.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("MuelleControlCenter");
        CLASS.get_or_init(|| {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(cc_window_proc),
                hInstance: instance.into(),
                lpszClassName: class,
                ..Default::default()
            });
        });
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class,
            w!("ControlCenter"),
            WS_POPUP,
            bounds.left,
            bounds.top,
            bounds.right - bounds.left,
            bounds.bottom - bounds.top,
            None,
            None,
            Some(instance.into()),
            None,
        )?;
        crate::menu::apply_popup_frame(hwnd);
        Ok(hwnd)
    }
}

unsafe extern "system" fn cc_window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let point = POINT {
        x: (l.0 as u32 & 0xffff) as i16 as i32,
        y: ((l.0 as u32 >> 16) & 0xffff) as i16 as i32,
    };
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_CLOSE => {
            post_window_event(POPUP_EVENT, hwnd, ACTION_CLOSE);
            return LRESULT(0);
        }
        WM_ACTIVATE if w.0 & 0xffff == WA_INACTIVE as usize => {
            post_window_event(POPUP_EVENT, hwnd, ACTION_CLOSE);
        }
        WM_CAPTURECHANGED if l.0 != hwnd.0 as isize => {
            return LRESULT(0);
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            let mut rect = RECT::default();
            let _ = unsafe { GetClientRect(hwnd, &mut rect) };
            if !contains(rect, point) {
                post_window_event(POPUP_EVENT, hwnd, ACTION_CLOSE);
            } else if msg == WM_LBUTTONDOWN {
                unsafe {
                    SetCapture(hwnd);
                }
                post_window_event(POPUP_EVENT, hwnd, ACTION_PRESS_FLAG - (l.0 as u32 as isize));
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            post_window_event(POPUP_EVENT, hwnd, ACTION_MOVE_FLAG + (l.0 as u32 as isize));
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            unsafe {
                let _ = ReleaseCapture();
            }
            post_window_event(POPUP_EVENT, hwnd, l.0 as u32 as isize);
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => return LRESULT(0),
        WM_KEYDOWN => {
            if w.0 as u16 == VK_ESCAPE.0 {
                post_window_event(POPUP_EVENT, hwnd, ACTION_CLOSE);
                return LRESULT(0);
            }
        }
        WM_SETCURSOR => {
            if let Some(res) = handle_set_cursor(hwnd, l) {
                return res;
            }
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_center_layout_computes_media_banner_tiles_and_subpages() {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let bar = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 28,
        };
        let cfg = ControlCenterDetailedConfig::default();

        // Main page with media card creates separated media card above main card + Sound Output/Project/Accessibility hits.
        let main = ControlLayout::compute(screen, bar, 1.0, &cfg, ControlPage::Main, true, 2);
        let Some(mc) = main.media_card else {
            panic!("media card present when show_media_card is enabled");
        };
        assert!(mc.bottom < main.main_card.top);
        assert!(main.tiles.len() >= 6);
        let Some(vr) = main.volume_row else {
            panic!("volume row present");
        };
        let pct_pt = POINT {
            x: (vr.track_rect.left + vr.track_rect.right) / 2,
            y: (vr.track_rect.top + vr.track_rect.bottom) / 2,
        };
        assert_eq!(main.hit(pct_pt, &[]), Some(ControlAction::SetVolume(50)));

        // Sound Output subpage lists devices and maps rows to device IDs cleanly.
        let devs = vec![cc::AudioOutputDevice {
            id: "spk-1".into(),
            name: "Speakers".into(),
            is_default: true,
        }];
        let snd = ControlLayout::compute(
            screen,
            bar,
            1.0,
            &cfg,
            ControlPage::SoundOutput,
            false,
            devs.len(),
        );
        let r0 = snd.sub_rows[0].0;
        let pt = POINT {
            x: (r0.left + r0.right) / 2,
            y: (r0.top + r0.bottom) / 2,
        };
        assert_eq!(
            snd.hit(pt, &devs),
            Some(ControlAction::SelectAudioOutput("spk-1".into()))
        );

        let no_radios = ControlLayout::compute_with_radios(
            screen,
            bar,
            1.0,
            &cfg,
            ControlPage::Main,
            false,
            0,
            false,
            false,
        );
        assert!(
            !no_radios
                .tiles
                .iter()
                .any(|(_, kind)| matches!(kind, QuickTileKind::Wifi | QuickTileKind::Bluetooth)),
            "absent Wi-Fi and Bluetooth radios must not render quick tiles"
        );
    }
}
