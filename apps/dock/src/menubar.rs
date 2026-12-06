//! Minimal macOS-style menu bar across the top of the screen.
//!
//! Hiding the Windows taskbar also hides its clock and status area; this bar
//! brings them back: the name of the app in front, the battery, a control
//! center button (opens the Windows quick settings: network, volume,
//! brightness) and the date and time (opens the notification center).
//!
//! Cost while idle: one timer that fires once a minute, on the minute, to
//! redraw the clock. Everything else is event-driven.
//!
//! With auto-hide on, the bar reserves no space and stays off screen. Resting
//! the pointer briefly at the top edge reveals it.
//!
//! Status items, right to left as on a Mac: clock, control center, search,
//! network, volume, battery, then Task View and Widgets. Search, Task View and
//! Widgets appear only if the user has them on the Windows taskbar. Network
//! and volume changes arrive through separate notifications; nothing polls.

mod controls;
mod events;
mod island;
mod keyboard;
mod lifecycle;
mod paint;
mod panels;
mod render;
mod visibility;
mod window;

#[cfg(test)]
mod island_tests;
#[cfg(test)]
mod mascot_tests;

use anyhow::Result;
use muelle_config::{IslandStyle, Language};
use muelle_shell::{
    accessories::{Kind as AccessoryKind, Snapshot as AccessorySnapshot},
    appbar::AppBar,
    status::{AudioWatch, Network, NetworkWatch, Privacy, TaskbarButtons, Volume},
    system::{self, Battery},
    watch::RegistryWatch,
};
use std::{
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};
use windows::{
    Foundation::TimeSpan,
    UI::Composition::{
        CompositionBrush, CompositionRectangleGeometry, CompositionScopedBatch,
        CompositionSurfaceBrush, Compositor, ContainerVisual, Desktop::DesktopWindowTarget,
        SpriteVisual,
    },
    Win32::{
        Foundation::{HWND, POINT, RECT},
        UI::WindowsAndMessaging::{HHOOK, WM_APP},
    },
    core::{Interface, h},
};
use windows_numerics::{Vector2, Vector3};

use crate::{
    accessories,
    appearance::{self, Material},
    bluetooth,
    gfx::Gfx,
    mascot,
    media::{self, Control as MediaControl, Track},
    scene::Theme,
    tray,
    usage::{ActiveProviders, Monitor as UsageMonitor, Provider, Snapshot},
};

use controls::media_time;
use island::IslandGeometry;
use paint::usage_row_height;

// Logical pixels.
const HEIGHT: f32 = 28.0;
const SIDE_MARGIN: f32 = 14.0;
const ITEM_GAP: f32 = 16.0;

static BAR_HEIGHT_MILLI: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(28_000);

pub(crate) fn set_bar_height_px(height: f32) {
    let clamped = height.clamp(22.0, 44.0);
    BAR_HEIGHT_MILLI.store(
        (clamped * 1000.0).round() as u32,
        std::sync::atomic::Ordering::Relaxed,
    );
}

#[must_use]
pub(crate) fn bar_height_px() -> f32 {
    BAR_HEIGHT_MILLI.load(std::sync::atomic::Ordering::Relaxed) as f32 / 1000.0
}
/// Extra clickable room around an item.
const HIT_SLOP: f32 = 7.0;

const MEDIA_CHANGED: u32 = WM_APP + 28;
const TRAY_CHANGED: u32 = WM_APP + 52;
const TRAY_REGISTRY_CHANGED: u32 = WM_APP + 53;
const VOLUME_CAPTURE_LOST: u32 = WM_APP + 31;
const AUDIO_CHANGED: u32 = WM_APP + 32;
const AUDIO_TICK: u32 = WM_APP + 33;
const BLUETOOTH_CHANGED: u32 = WM_APP + 34;
const MUSIC_FOCUS_LOST: u32 = WM_APP + 35;
const VOLUME_TIMER: usize = 4;
const PROGRESS_TIMER: usize = 5;
const VOLUME_HUD_TIMER: usize = 11;
const VOLUME_HUD_TIMEOUT_MS: u32 = 1_400;
/// The system monitor's samples (issue #64): every 2 s while it shows, and
/// a first one soon after it appears.
const MONITOR_TIMER: usize = 6;
const MONITOR_EVERY_MS: u32 = 2_000;
const MONITOR_FIRST_MS: u32 = 500;
/// Its two lines per column, smaller than the bar's text so both fit.
const MONITOR_FONT: f32 = 10.0;
/// How far each line reaches past the middle of the bar, in logical pixels.
const MONITOR_TUCK: f32 = 1.0;
const MONITOR_COLUMN_GAP: f32 = 8.0;
/// The network lost this long is worth a word from the mascot; shorter
/// drops (Wi-Fi roaming, a router restarting) say nothing.
const NETWORK_TIMER: usize = 7;
const OFFLINE_GRACE: Duration = Duration::from_secs(8);
/// A player between tracks (YouTube loading the next video, a browser tab
/// navigating) drops its media session for a second or two. The last track
/// stays shown that long, so Next and Previous keep the music popup open.
const TRACK_GAP_TIMER: usize = 8;
const TRACK_GAP: Duration = Duration::from_secs(4);
/// Brief dwell before hovering the notch/island expands its popup, so passing
/// through the top edge does not flash it open.
const ISLAND_HOVER_TIMER: usize = 9;
const ISLAND_HOVER_DELAY_MS: u32 = 150;
const PANEL_CLOSE_TIMER: usize = 10;
const PANEL_CLOSE_MS: u32 = 140;
const PANEL_CLOSE_FALLBACK_MS: u32 = PANEL_CLOSE_MS + 140;
const PANEL_CLOSE_DONE: u32 = WM_APP + 36;
const ACCESSORIES_CHANGED: u32 = WM_APP + 30;

const CLOCK_TIMER: usize = 1;
const POINTER_TIMER: usize = 2;
const POINTER_CHECK_MS: u32 = 100;
const HIDE_ANIMATION_TIMER: usize = 3;
const SLIDE_ANIM_TIMER: usize = 12;
const SLIDE_TIMER_MS: u32 = 15;
const REVEAL_MS: u32 = 260;
const HIDE_MS: u32 = 210;
const REVEAL_COMMIT_TIMEOUT_MS: u64 = 90;
// Recovery only; normal completion comes from `step_animation`, not this timer.
const HIDE_FALLBACK_MS: u32 = HIDE_MS + 250;
const HIDE_ANIMATION_DONE: u32 = WM_APP + 29;
const REVEAL_COMMIT: u32 = WM_APP + 38;
const ISLAND_SINGLE_WIDTH: f32 = 145.0;
const ISLAND_EXPANDED_WIDTH: f32 = 440.0;
const ISLAND_ROW_HEIGHT: f32 = 118.0;
const BUBBLE_VERTICAL_INSET: f32 = 2.5;
const BUBBLE_MUSIC_WIDTH: f32 = 164.0;
const BUBBLE_PROVIDER_WIDTH: f32 = 62.0;
const BUBBLE_USAGE_PADDING: f32 = 16.0;
const PANEL_GAP: f32 = 5.0;
const PANEL_RADIUS: f32 = 18.0;
const PANEL_SHADOW_MARGIN: f32 = 20.0;
const WM_POWERBROADCAST: u32 = 0x0218;
const WM_MOUSELEAVE: u32 = 0x02A3;
/// AppBar notifications need a message id; the bar ignores them.
const APPBAR_CALLBACK: u32 = WM_APP + 20;
/// Posted by the network watch; audio uses its own coalesced notification.
const STATUS_CHANGED: u32 = WM_APP + 21;
/// Posted by the bar to itself to update from the message loop.
const TICK: u32 = WM_APP + 22;
const USAGE_CHANGED: u32 = WM_APP + 23;
const DISMISS_ISLAND: u32 = WM_APP + 24;
/// Privacy activity or the user's taskbar preferences changed.
const REGISTRY_CHANGED: u32 = WM_APP + 25;
/// `wParam` of WM_SETTINGCHANGE when the work area changes, which every
/// AppBar reservation (the dock's, this bar's) causes.
const SPI_SETWORKAREA: usize = 0x002F;
/// A `TICK` is already posted.
static TICK_PENDING: AtomicBool = AtomicBool::new(false);
static AUDIO_TICK_PENDING: AtomicBool = AtomicBool::new(false);
/// Segoe Fluent Icons code points.
pub(crate) mod glyph {
    pub const ETHERNET: char = '\u{E839}';
    pub const OFFLINE: char = '\u{F384}';
    pub const AIRPLANE: char = '\u{E709}';
    pub const VOLUME: [char; 4] = ['\u{E992}', '\u{E993}', '\u{E994}', '\u{E995}'];
    pub const MUTE: char = '\u{E74F}';
    pub const SEARCH: char = '\u{E721}';
    pub const TASK_VIEW: char = '\u{E7C4}';
    pub const WIDGETS: char = '\u{F246}';
    /// The taskbar's "show hidden icons" arrow.
    pub const HIDDEN_ICONS: char = '\u{E70E}';
    pub const MICROPHONE: char = '\u{E720}';
    pub const CAMERA: char = '\u{E722}';
    pub const MOUSE: char = '\u{E962}';
    pub const HEADSET: char = '\u{E95B}';
    pub const KEYBOARD: char = '\u{E765}';
    pub const GAMEPAD: char = '\u{E7FC}';
    pub const BLUETOOTH: char = '\u{E702}';
    /// The bell of the Windows 11 notification center ("Ringer").
    pub const NOTIFICATIONS: char = '\u{EA8F}';
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    AccessoryIndicator,
    QuickSettings,
    Notifications,
    /// The clock: the user's own target, or the notification center.
    Clock,
    /// The battery: power settings.
    Power,
    /// The Wi-Fi, Ethernet or offline icon: the list of networks.
    Network,
    Sound,
    Search,
    TaskView,
    Widgets,
    HiddenIcons,
    TrayIcon(u64),
    InputLanguage,
    Microphone,
    Camera,
    Bluetooth,
    /// The system monitor: Task Manager, which lists what uses each.
    SystemMonitor,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MenuBarWidgets {
    pub island_style: IslandStyle,
    /// Expand the music or AI usage island on hover (`Config::menu_bar_island_hover_expand`).
    pub island_hover_expand: bool,
    /// The notification bell at the right end (`Config::menu_bar_notifications`).
    pub notifications: bool,
    /// CPU, memory and network speed (`Config::menu_bar_system_monitor`).
    pub system_monitor: bool,
    pub height_px: f32,
    pub font_size_px: f32,
    pub item_gap_px: f32,
    pub volume_wheel_step_percent: u8,
    pub clock_opens_notification_center: bool,
    pub hiding_bg: Option<[u8; 3]>,
    pub hiding_opacity: Option<u8>,
    pub right_items: muelle_config::MenuBarRightItemsConfig,
}

impl Default for MenuBarWidgets {
    fn default() -> Self {
        Self {
            island_style: IslandStyle::Notch,
            island_hover_expand: false,
            notifications: false,
            system_monitor: false,
            height_px: HEIGHT,
            font_size_px: 12.5,
            item_gap_px: ITEM_GAP,
            volume_wheel_step_percent: 4,
            clock_opens_notification_center: true,
            hiding_bg: None,
            hiding_opacity: None,
            right_items: muelle_config::MenuBarRightItemsConfig::default(),
        }
    }
}

/// Network, volume and taskbar buttons, read only when Windows reports a change.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Status {
    bluetooth_on: bool,
    network: Network,
    volume: Option<Volume>,
    buttons: TaskbarButtons,
    privacy: Privacy,
    battery_percentage: bool,
}

/// What the bar was last drawn for.
#[derive(Clone, PartialEq)]
struct Look {
    tray: tray::Snapshot,
    accessories: [Option<AccessoryReading>; 2],
    /// The system monitor's lines (see `MenuBar::monitor_lines`) while on.
    monitor: Option<[String; 4]>,
    language: Language,
    screen: RECT,
    scale: f32,
    /// The theme's material; `light` and `glass` are its other two halves
    /// (see `appearance::Look`).
    material: Material,
    light: bool,
    /// See `system::transparency_enabled`.
    glass: bool,
    app_name: String,
    /// The app in front is on another display: its name shows dimmed here,
    /// as macOS does on the menu bars of the other displays.
    dim_app: bool,
    clock: String,
    /// The input language indicator, when more than one is installed.
    input: Option<String>,
    battery: Option<Battery>,
    status: Status,
    widgets: MenuBarWidgets,
    usage: Snapshot,
    usage_enabled: bool,
    active_providers: ActiveProviders,
    panel: Option<Island>,
    usage_refreshing: bool,
    track: Option<Track>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AccessoryReading {
    kind: AccessoryKind,
    percent: Option<u8>,
}

// Compare only visible readings: unrelated names/devices do not redraw the bar.
fn accessory_readings(snapshot: &AccessorySnapshot) -> [Option<AccessoryReading>; 2] {
    snapshot.compact().map(|device| {
        device.map(|device| AccessoryReading {
            kind: device.kind,
            percent: device.percent,
        })
    })
}

impl Look {
    fn popup_theme(&self) -> Theme {
        Theme::for_popup_look(appearance::Look {
            material: self.material,
            light: self.light,
            glass: self.glass,
        })
    }
    fn panel_content_height(&self) -> f32 {
        match self.panel {
            Some(Island::Music | Island::Volume) => 180.0,
            Some(Island::Usage) => {
                74.0 + Provider::ALL
                    .into_iter()
                    .filter(|provider| self.active_providers.has(*provider))
                    .map(|provider| usage_row_height(self.usage.get(provider)))
                    .sum::<f32>()
            }
            None => 0.0,
        }
    }

    fn panel_height(&self) -> f32 {
        let natural = self.panel_content_height();
        if self.panel == Some(Island::Usage) {
            let available = (self.screen.bottom - self.screen.top) as f32 / self.scale
                - self.widgets.height_px
                - PANEL_GAP
                - PANEL_SHADOW_MARGIN;
            natural.min(available.max(0.0))
        } else {
            natural
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Island {
    Music,
    Usage,
    /// The volume slider under the speaker icon (issue #55): not opened
    /// from the island, so it has no trigger there.
    Volume,
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Span {
    left: f32,
    right: f32,
}

impl Span {
    fn width(self) -> f32 {
        self.right - self.left
    }
    fn fraction(self, x: f32) -> Option<f64> {
        (x.is_finite() && self.width() > 0.0)
            .then(|| f64::from(((x - self.left) / self.width()).clamp(0.0, 1.0)))
    }
}

struct SeekGesture {
    span: Span,
    track: Track,
    fraction: f64,
    pending: Option<(u64, Instant)>,
}

impl SeekGesture {
    fn settled(&self, current: Option<&Track>, result: Option<bool>, now: Instant) -> bool {
        match result {
            None => false,
            Some(false) => true,
            Some(true) => self
                .track
                .timeline
                .zip(current.and_then(|track| track.timeline))
                .is_some_and(|(target, actual)| {
                    target
                        .preview(self.fraction)
                        .position_at(now)
                        .abs_diff(actual.position_at(now))
                        <= Duration::from_secs(3)
                }),
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
struct VolumeTrack {
    center_x: f32,
    top: f32,
    bottom: f32,
}

#[derive(Clone, Copy)]
enum IslandAction {
    Toggle(Island),
    Media(MediaControl),
    Player(u64),
    Volume(VolumeTrack),
    Seek(Span),
    Mute,
    Refresh,
    ScrollUsage(i8),
}

#[derive(Clone, Copy)]
struct IslandHit {
    bounds: (f32, f32, f32, f32),
    action: IslandAction,
}

/// A retained, clipped body. Wheel/arrow input only changes its transform and
/// arrow opacity; no quota queries or redraws.
struct UsageViewport {
    content: ContainerVisual,
    maximum: f32,
    scale: f32,
    bounds: (f32, f32, f32, f32),
    up: SpriteVisual,
    down: SpriteVisual,
}

impl IslandHit {
    fn at(&self, x: f32, y: f32) -> bool {
        let (left, top, right, bottom) = self.bounds;
        x >= left && x < right && y >= top && y < bottom
    }
}

struct ExitAnimation {
    batch: CompositionScopedBatch,
    completed: i64,
}

#[derive(Clone, Debug)]
struct SlideAnim {
    from: f32,
    to: f32,
    started: Instant,
    duration: Duration,
    waiting_commit: bool,
    commit_requested_at: Instant,
}

/// Only these retained visuals move during a volume gesture. Album artwork,
/// track labels and the rest of the menu bar keep their existing visual tree.
struct VolumeControls {
    compositor: Compositor,
    fill: SpriteVisual,
    value: SpriteVisual,
    geometry: IslandGeometry,
    label_percent: u8,
    scale_y: Option<f32>,
}

/// Only the progress fill and time labels change while the popup is open.
struct ProgressControls {
    compositor: Compositor,
    fill: SpriteVisual,
    elapsed: SpriteVisual,
    total: SpriteVisual,
    geometry: IslandGeometry,
    width: f32,
    fraction: Option<f32>,
    elapsed_seconds: Option<u64>,
    total_seconds: Option<u64>,
}

fn animate_scalar(
    compositor: &Compositor,
    visual: &SpriteVisual,
    property: &windows::core::HSTRING,
    target: f32,
    duration_ms: i64,
    linear: bool,
) -> Result<()> {
    let anim = compositor.CreateScalarKeyFrameAnimation()?;
    anim.SetDuration(TimeSpan {
        Duration: duration_ms * 10_000,
    })?;
    anim.InsertExpressionKeyFrame(0.0, h!("this.StartingValue"))?;
    if linear {
        let lin = compositor.CreateLinearEasingFunction()?;
        anim.InsertKeyFrameWithEasingFunction(1.0, target, &lin)?;
    } else {
        let ease = compositor
            .CreateCubicBezierEasingFunction(Vector2::new(0.16, 1.0), Vector2::new(0.3, 1.0))?;
        anim.InsertKeyFrameWithEasingFunction(1.0, target, &ease)?;
    }
    visual.StartAnimation(property, &anim)?;
    Ok(())
}

impl ProgressControls {
    fn paint(&mut self, gfx: &Gfx, timeline: media::Timeline, now: Instant) -> Result<()> {
        let position = timeline.position_at(now);
        let px = |v| self.geometry.px(v);
        let dur_secs = timeline.duration.as_secs_f64().max(0.001);
        let cur_frac = (position.as_secs_f64() / dur_secs).clamp(0.0, 1.0) as f32;
        let advancing = timeline.advancing(now);
        let target_frac = if advancing {
            ((position.as_secs_f64() + 0.25) / dur_secs).clamp(0.0, 1.0) as f32
        } else {
            cur_frac
        };
        let prev = self.fraction.replace(cur_frac);
        let animated = system::animations_enabled();
        if let Some(prev) = prev
            && (target_frac - prev).abs() >= 0.00005
            && animated
        {
            let big_jump = (cur_frac - prev).abs() > 0.05 || !advancing;
            let ms = if big_jump { 150 } else { 255 };
            if animate_scalar(
                &self.compositor,
                &self.fill,
                h!("Scale.X"),
                target_frac,
                ms,
                !big_jump,
            )
            .is_err()
            {
                self.fill.SetScale(Vector3::new(cur_frac, 1.0, 1.0))?;
            }
        } else {
            self.fill.SetScale(Vector3::new(cur_frac, 1.0, 1.0))?;
            if prev.is_none() && advancing && animated && (target_frac - cur_frac).abs() >= 0.00005
            {
                let _ = animate_scalar(
                    &self.compositor,
                    &self.fill,
                    h!("Scale.X"),
                    target_frac,
                    255,
                    true,
                );
            }
        }
        for (visual, cached, seconds, right) in [
            (
                &self.elapsed,
                &mut self.elapsed_seconds,
                position.as_secs(),
                false,
            ),
            (
                &self.total,
                &mut self.total_seconds,
                timeline.duration.as_secs(),
                true,
            ),
        ] {
            if *cached == Some(seconds) {
                continue;
            }
            let label = gfx.text_brush_sized(
                &media_time(seconds),
                self.geometry.scale,
                10.0,
                false,
                self.geometry.ink(),
            )?;
            visual.SetBrush(&label.brush.cast::<CompositionBrush>()?)?;
            visual.SetSize(Vector2::new(label.width, label.height))?;
            if right {
                visual.SetOffset(Vector3::new(
                    px(26.0) + self.width - label.width,
                    px(148.0),
                    0.0,
                ))?;
            }
            *cached = Some(seconds);
        }
        Ok(())
    }
}

impl VolumeControls {
    fn move_to(&mut self, percent: u8) -> Result<()> {
        let frac = (f32::from(percent) / 100.0).clamp(0.0, 1.0);
        if self.scale_y.is_some_and(|v| (v - frac).abs() <= 0.001) {
            return Ok(());
        }
        let prev = self.scale_y.replace(frac);
        if prev.is_some() && system::animations_enabled() {
            if animate_scalar(
                &self.compositor,
                &self.fill,
                h!("Scale.Y"),
                frac,
                130,
                false,
            )
            .is_err()
            {
                self.fill.SetScale(Vector3::new(1.0, frac, 1.0))?;
            }
        } else {
            self.fill.SetScale(Vector3::new(1.0, frac, 1.0))?;
        }
        Ok(())
    }

    fn paint(&mut self, gfx: &Gfx, percent: u8) -> Result<()> {
        self.move_to(percent)?;
        if self.label_percent != percent {
            let label = gfx.text_brush_sized(
                &format!("{percent}%"),
                self.geometry.scale,
                10.5,
                false,
                self.geometry.ink(),
            )?;
            self.value
                .SetBrush(&label.brush.cast::<CompositionBrush>()?)?;
            self.value
                .SetSize(Vector2::new(label.width, label.height))?;
            self.value.SetOffset(Vector3::new(
                (self.geometry.width - label.width) / 2.0,
                self.geometry.px(12.0),
                0.0,
            ))?;
            self.label_percent = percent;
        }
        Ok(())
    }
}

impl Drop for ExitAnimation {
    fn drop(&mut self) {
        let _ = self.batch.RemoveCompleted(self.completed);
    }
}

pub struct MenuBar {
    bluetooth: Option<bluetooth::Monitor>,
    /// In the bar row, where the pointer keeps the volume slider open: the
    /// speaker and the width of the slider under it. Empty while closed.
    volume_row_span: Span,
    accessories: Option<accessories::Monitor>,
    accessories_enabled: bool,
    accessory_retry_at: Instant,
    /// The system monitor's counters, only while it samples (issue #64).
    monitor: Option<muelle_shell::monitor::Sampler>,
    monitor_reading: muelle_shell::monitor::Reading,
    /// Widest each monitor column has been at this scale: digits changing
    /// width must not shift the rest of the bar every two seconds.
    monitor_widths: (f32, [f32; 2]),
    hwnd: HWND,
    _target: DesktopWindowTarget,
    /// Clipped root stage that crops the sliding `surface` cleanly at `y = 0`.
    stage_root: ContainerVisual,
    clip_geo: CompositionRectangleGeometry,
    /// Stable parent: content refreshes must not restart reveal animations.
    surface: ContainerVisual,
    slide_progress: f32,
    slide_anim: Option<SlideAnim>,
    cloaked: bool,
    appbar: Option<AppBar>,
    app_name: String,
    look: Option<Look>,
    tray: Option<tray::Watch>,
    tray_registry: Option<RegistryWatch>,
    /// Clickable spans, in window pixels.
    zones: Vec<(f32, f32, Action)>,
    /// Separate clickable spans for wireless accessory indicators (kept out of `zones`).
    accessory_zones: Vec<(f32, f32)>,
    visible: bool,
    /// Whether the bar hides now, until the pointer reaches the top edge:
    /// always with "Automatically hide", and with "Intelligent" while the
    /// window in front reaches under it (`covered`).
    auto_hide: bool,
    /// The user's choice of hiding (`Config::menu_bar_auto_hide`).
    hide_setting: bool,
    /// Intelligent hiding (`Config::menu_bar_smart_hide`, issue #61): like
    /// the dock's, the bar hides only while the window in front reaches
    /// under it. It reserves no strip of the screen then, or each switch
    /// would resize every maximized window.
    smart: bool,
    keep_windows_below: bool,
    /// The window in front reaches under the bar (see `set_covered`).
    covered: bool,
    /// With auto-hide on: the pointer is at the top edge, so the bar shows.
    revealed: bool,
    was_reserving: bool,
    clearance_synced: bool,
    pushed_windows: Vec<muelle_shell::tracker::PushedWindow>,
    hide_until: Option<Instant>,
    animation_epoch: usize,
    /// Where the full bar goes on screen.
    bounds: RECT,
    status: Status,
    widgets: MenuBarWidgets,
    /// What the clock opens (`Config::menu_bar_clock_target`). Not drawn, so
    /// it lives outside `widgets` and changing it redraws nothing.
    clock_target: Option<String>,
    usage: Option<UsageMonitor>,
    /// Where each provider sits in the closed island, as screen x.
    usage_anchors: Vec<(Provider, i32)>,
    /// A moment for the crab, waiting for the dock (see `take_cue`).
    cue: Option<(mascot::Act, i32)>,
    /// Whether the network was up at the last reading (`None` before the
    /// first), since when it is down, and whether that was told.
    online: Option<bool>,
    offline_since: Option<Instant>,
    offline_told: bool,
    media: Option<Arc<media::Watch>>,
    /// Since when the player has shown no track while the bar still shows
    /// its last one (see `TRACK_GAP`).
    track_gone_since: Option<Instant>,
    /// "Show what is playing": off, nothing listens to media sessions.
    media_enabled: bool,
    cover: Option<(
        Option<Arc<muelle_shell::icons::IconImage>>,
        CompositionSurfaceBrush,
    )>,
    volume_drag: Option<VolumeTrack>,
    seek_gesture: Option<SeekGesture>,
    suppress_seek_release: bool,
    pending_volume: Option<u8>,
    volume_target: Option<u8>,
    volume_wheel_accum: i32,
    volume_hud_open: bool,
    volume_controls: Option<VolumeControls>,
    last_volume_scale: Option<f32>,
    progress_controls: Option<ProgressControls>,
    last_progress: Option<(media::Track, f32)>,
    progress_timer: bool,
    usage_scroll: f32,
    usage_viewport: Option<UsageViewport>,
    suppress_volume_release: bool,
    panel: Option<Island>,
    /// Island trigger the pointer is dwelling on while waiting for `ISLAND_HOVER_TIMER`.
    hover_island: Option<Island>,
    /// Retained container visual for the expanded island popup, used for smooth
    /// GPU-composited open, switch, and close animations.
    panel_visual: Option<ContainerVisual>,
    panel_exit: Option<ExitAnimation>,
    panel_epoch: usize,
    visual_height: i32,
    triggers_span: Span,
    panel_span: Span,
    /// The widest free stretch of the bar, where the mascot can walk (see
    /// `walkway`), in window pixels; empty when there is too little.
    walk_span: Span,
    island_hits: Vec<IslandHit>,
    outside_click_hook: Option<HHOOK>,
    keyboard: Option<keyboard::MusicKeyboard>,
    /// Held for their callbacks; dropping them unsubscribes.
    _network: Option<NetworkWatch>,
    /// Hears when apps start or stop using the microphone or camera.
    privacy_watch: Option<RegistryWatch>,
    /// Windows' taskbar preferences, including the battery percentage.
    settings_watch: Option<RegistryWatch>,
    /// Search uses its own Windows preference key.
    search_watch: Option<RegistryWatch>,
    /// Airplane mode on or off, which may not change any connection.
    airplane_watch: Option<RegistryWatch>,
    /// Energy saver on or off arrives as `WM_POWERBROADCAST`; glass follows.
    _saver_watch: Option<muelle_shell::power::SaverWatch>,
    audio: Option<AudioWatch>,
    /// Set on a copy of the bar for another display (see `create_mirror`):
    /// it draws what the primary bar reads and reads nothing itself.
    mirror: Option<Mirror>,
    /// The copies on the other displays, kept in step by `apply_look`.
    mirrors: Vec<MenuBar>,
    /// The display of the window in front, when known: the app name is
    /// dimmed on the bars of the other displays.
    active_display: Option<RECT>,
}

/// What a copy of the bar on another display needs of its own.
struct Mirror {
    /// The display it is on, as its screen rectangle.
    display: RECT,
    /// What it last drew, from the primary bar's look: redrawn as is when
    /// it shows again, without reading anything.
    source: Option<Look>,
}

/// What reaches a copy of the bar on another display (see `mirror_proc`).
pub enum MirrorEvent {
    /// Button down: a seek or volume drag may start.
    Press(f32, f32),
    /// Button up: ends a drag, or else is a click.
    Release(f32, f32),
    Context(f32, f32),
    /// The mouse capture was lost during a drag.
    CaptureLost,
    PointerMoved(f32, f32),
    CheckPointer,
    IslandHover,
    FinishHide(Option<usize>),
    FinishPanelClose(Option<usize>),
    RevealCommit(usize),
    SlideTick,
    Scroll(POINT, i16),
    VolumeFlush,
    VolumeHudTick,
    ProgressTick,
    Dismiss,
}
