//! Persistent Muelle configuration stored in `%APPDATA%\Muelle\config.json`.

use std::{
    env,
    fs::{self, File, TryLockError},
    io::{self, Write},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub mod detailed;
pub mod usage;
pub use detailed::{
    AccessoryWidgetDetailedConfig, AltTabDetailedConfig, CONFIG_SECTION_NAMES,
    CalendarDetailedConfig, ControlCenterDetailedConfig, DetailedConfigs, DockDetailedConfig,
    MenuBarDetailedConfig, MenuBarRightItemsConfig, StartContextMenuConfig, StartDetailedConfig,
    WinTabDetailedConfig, default_configs_dir, save_section,
};
pub use usage::{AppUsageEntry, AppUsageStore, default_usage_path, normalize_usage_key};

pub const CURRENT_VERSION: u32 = 1;

/// Error reading or saving the configuration.
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("could not access `{path}`: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("`{path}` is not a valid configuration: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("could not serialize the configuration")]
    Serialize(#[from] serde_json::Error),
}

/// User settings. Missing fields use their default values, so adding fields
/// does not break existing configuration files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub version: u32,
    /// Pinned items in dock order: apps, and the ids of `groups`.
    pub pinned: Vec<String>,
    /// Pinned apps gathered in one dock icon each.
    pub groups: Vec<DockGroup>,
    pub recent: Vec<String>,
    /// The apps pinned to the Windows taskbar when the dock last looked, to
    /// bring pins and unpins made there (even while Muelle was closed) to the
    /// dock. `None` until it first looks.
    pub taskbar_pins: Option<Vec<String>>,
    #[serde(alias = "auto_hide")]
    pub auto_hide: bool,
    /// Hide only when the foreground app overlaps the dock; leave desktop visible.
    /// Missing in an existing file means the legacy always-visible mode. New
    /// installations and Reset use Config::default(), which enables this mode.
    #[serde(default)]
    pub smart_hide: bool,
    /// Icon side at rest, in logical pixels.
    pub icon_size: u32,
    pub magnification: bool,
    /// Side of the icon under the cursor, in logical pixels.
    pub magnified_size: u32,
    /// The screen edge the dock sits on. Bottom by default, as on macOS;
    /// never the top, which belongs to the menu bar.
    pub dock_position: DockPosition,
    /// Fixed display interface identity; None preserves automatic edge switching.
    pub dock_monitor: Option<String>,
    /// Distance from the chosen screen edge, in logical pixels.
    pub dock_edge_gap: u32,
    pub dock_density: DockDensity,
    pub dock_auto_hide_speed: DockAutoHideSpeed,
    pub show_start: bool,
    pub show_trash: bool,
    pub show_downloads: bool,
    /// Keep Explorer pinned; otherwise it appears only while its windows are open.
    pub pin_explorer: bool,
    /// Genie effect when minimizing. On by default; while enabled, the dock
    /// turns off the system's own window transitions (see plan, "Efecto genio").
    pub genie: bool,
    /// How long the genie takes (issue #27). `Normal` is the original speed.
    pub genie_speed: GenieSpeed,
    /// Minimized windows get a live thumbnail in the right section of the
    /// dock. Off by default: they go into their app's icon instead.
    pub show_minimized: bool,
    /// Include shell-cloaked windows from Windows/tiling-WM workspaces.
    /// Off by default to preserve the current-desktop taskbar behavior.
    pub show_other_workspaces: bool,
    /// An app's right-click menu starts with its jump list (pinned and recent
    /// items, tasks), as on the Windows taskbar. Off, the menu has only the
    /// dock's own items and no jump list is read.
    /// With `jump_lists`, right-clicking a dock icon includes its Windows items.
    pub jump_lists: bool,
    /// Show floating playback controls (prev/play/next) beneath a window hover
    /// preview or active media app in the dock.
    pub dock_media_controls: bool,
    /// Customize dock background color (`#RRGGBB`) while Automatic or Intelligent hiding is active.
    pub dock_hiding_background: Option<String>,
    /// Customize dock background opacity (`0..=100`%) while Automatic or Intelligent hiding is active.
    pub dock_hiding_opacity: Option<u8>,
    /// Mirror Windows taskbar pins/unpins onto the Dock dynamically (off by default to keep Dock pins independent).
    pub dock_sync_taskbar_pins: bool,
    /// Hide Windows installers and UI/overlay system hosts (PickerHost, ScreenClippingHost, msiexec, etc.) from the Dock unless explicitly pinned.
    pub dock_hide_system_hosts: bool,
    /// Keep Menu Bar work-area clearance active so open apps stay below the top bar even in Automatic/Intelligent hiding.
    pub menu_bar_keep_windows_below: bool,
    /// Customize menu bar background color (`#RRGGBB`) while Automatic or Intelligent hiding is active.
    pub menu_bar_hiding_background: Option<String>,
    /// Customize menu bar background opacity (`0..=100`%) while Automatic or Intelligent hiding is active.
    pub menu_bar_hiding_opacity: Option<u8>,
    /// Per-item visibility controls for the right-hand status area of the Menu Bar.
    pub menu_bar_right_items: MenuBarRightItemsConfig,
    /// macOS-style bar across the top with the clock and status items.
    pub menu_bar: bool,
    /// Keep the menu bar off screen until the pointer touches the top edge.
    pub menu_bar_auto_hide: bool,
    /// Intelligent hiding of the menu bar, as the dock's (issue #61): it
    /// shows unless the window in front reaches under it. Settings offers it
    /// and `menu_bar_auto_hide` as one choice; auto-hide wins if both are on.
    pub menu_bar_smart_hide: bool,
    /// Show supported AI providers' plan usage in the menu bar.
    pub ai_usage: bool,
    /// Show what is playing (title, controls) in the menu bar. With this and
    /// `ai_usage` off there is no island at all (issue #28).
    pub menu_bar_music: bool,
    /// Visual style and placement of the music and AI usage island in the menu bar.
    pub menu_bar_island_style: IslandStyle,
    /// Expand the music or AI usage island automatically on pointer hover.
    pub menu_bar_island_hover_expand: bool,
    /// A bell at the right end of the menu bar that opens the Windows
    /// notification center (issue #55). Off by default, so the bar looks as
    /// it always did; the clock opens notifications either way unless
    /// `menu_bar_clock_target` says otherwise.
    pub menu_bar_notifications: bool,
    /// Use Muelle's redesigned Notification, Calendar & Focus center when clicking
    /// the menu bar clock or bell, instead of opening Windows' native pane.
    pub menu_bar_notification_center: bool,
    /// Show Muelle's custom glass toast banners instead of relying only on Windows' native banners.
    pub notifications_custom_toasts: bool,
    pub notification_center_show_notifications: bool,
    pub notification_center_show_calendar: bool,
    pub notification_center_show_focus: bool,
    pub notification_center_week_start: WeekStart,
    pub notification_center_appearance: Option<Appearance>,
    /// Open Muelle's redesigned Start menu instead of Windows' native Start.
    pub start_menu_custom: bool,
    pub start_menu_layout: StartMenuLayout,
    pub start_menu_size: StartMenuSize,
    pub start_menu_show_search: bool,
    /// Rank frequently used apps first in Start search results and top lists.
    pub start_menu_prioritize_frequent: bool,
    pub start_menu_show_pinned: bool,
    pub start_menu_show_footer: bool,
    /// Show all apps directly inside category cards rather than capping per category.
    pub start_menu_category_show_all: bool,
    /// Maximum apps displayed inside each category card when `start_menu_category_show_all` is false.
    pub start_menu_category_limit: u32,
    /// User-created Start categories and the app IDs assigned to them.
    pub start_menu_custom_categories: Vec<CustomStartCategory>,
    /// Built-in default Start categories hidden/deleted by the user (`"productivity"`, `"developer"`, `"creativity"`, `"utilities"`, `"other"`).
    pub start_menu_hidden_categories: Vec<String>,
    /// Attempt launching direct app uninstallers from Start context menu without opening Settings when possible.
    pub start_menu_direct_uninstall: bool,
    /// Keep the Start menu Pinned section at compact 1-row height and scroll vertically.
    pub start_menu_pinned_scroll: bool,
    /// Maximum apps displayed in Start Pinned (`0` shows all).
    pub start_menu_pinned_max: u32,
    /// Start-specific pinned app IDs (`None` mirrors Dock pins until explicitly customized).
    pub start_menu_pinned: Option<Vec<String>>,
    /// Per-action visibility flags for right-click context menus in Start & Category widgets.
    pub start_menu_context_menu: StartContextMenuConfig,
    pub start_menu_appearance: Option<Appearance>,
    /// Replace Windows Quick Settings flyout with Muelle Control Center.
    pub menu_bar_control_center: bool,
    pub control_center_show_media: bool,
    pub control_center_appearance: Option<Appearance>,
    /// Replace Windows native Alt+Tab with Muelle's custom glass window switcher.
    pub alt_tab_custom: bool,
    pub alt_tab_show_thumbnails: bool,
    pub alt_tab_show_titles: bool,
    pub alt_tab_max_columns: u32,
    pub alt_tab_appearance: Option<Appearance>,
    /// Replace Windows native `Win+Tab` Task View with Muelle's redesigned overview.
    pub win_tab_custom: bool,
    pub win_tab_show_desktops: bool,
    pub win_tab_show_thumbnails: bool,
    pub win_tab_appearance: Option<Appearance>,
    /// Clicking a wireless accessory percentage opens the detailed battery popup widget.
    pub accessory_widget_on_click: bool,
    pub accessory_widget_appearance: Option<Appearance>,
    /// What clicking the clock opens: an app, a shortcut, a document or a URI
    /// (e.g. the Clock app or a calendar). `None` keeps the notification
    /// center and calendar, as on the Windows taskbar.
    pub menu_bar_clock_target: Option<String>,
    /// CPU, memory and network speed in the menu bar (issue #64). Off by
    /// default: off, nothing is sampled; on, every 2 s only while the bar
    /// is on screen.
    pub menu_bar_system_monitor: bool,
    /// The menu bar on every display, as macOS draws it, not only on the
    /// primary one. On by default; the other displays show the same bar,
    /// with the app name dimmed where that app is not.
    pub menu_bar_all_displays: bool,
    /// Opt-in peripheral monitoring. Off means no accessory reader or queries.
    pub accessory_battery: bool,
    /// Weather card; enabled by default.
    pub weather: bool,
    /// Placement of the Weather card on the Dock or monitor edge corners.
    pub weather_position: DockWidgetPosition,
    /// Show digital clock & date capsule on the Dock; enabled by default.
    pub dock_clock: bool,
    /// Placement of the Clock capsule on the Dock or monitor edge corners.
    pub dock_clock_position: DockWidgetPosition,
    /// Display preference only: provider data and caches always remain Celsius.
    pub weather_temperature_unit: WeatherTemperatureUnit,
    /// A coarse Windows fix obtained by Settings with foreground consent.
    pub weather_location: Option<WeatherLocation>,
    /// City resolved from the automatic fix, never the manual city preference.
    pub weather_auto_city: Option<WeatherCity>,
    pub weather_location_mode: WeatherLocationMode,
    /// An explicit city never replaces the cached Windows location.
    pub weather_city: Option<WeatherCity>,
    /// The dot under apps that have windows open.
    pub show_indicators: bool,
    /// The section of recently used apps that are not pinned.
    pub show_recents: bool,
    /// Icons bounce while the app they open is starting.
    pub bounce_on_open: bool,
    /// The mascot comes out for moments worth it (an AI plan resetting or
    /// running out, the charger, energy saver).
    pub mascot: bool,
    /// Which one: Claude's crab by default, the cat, the fox, the capybara,
    /// the mochi or the girl.
    pub mascot_character: MascotCharacter,
    /// Keep a lively companion on the visible Dock between events, visiting
    /// the menu bar now and then. On by default; does not prevent automatic
    /// hiding or animate in energy saver.
    pub mascot_always_visible: bool,
    /// The mascot also suggests a break after 90 minutes of work without a
    /// pause. Off by default: a reminder is only welcome when asked for.
    pub mascot_break_reminder: bool,
    /// Settings asks GitHub Releases for a newer version when it opens. The
    /// only network access in Muelle, so it can be turned off.
    pub check_updates: bool,
    /// With `check_updates`: once a day, while the user is away from the
    /// computer, new versions are downloaded and installed without asking.
    pub auto_update: bool,
    pub language: Language,
    /// The look of the dock, the menu bar and their menus and panels.
    /// `Auto` (the default) follows Windows' light or dark mode.
    pub appearance: Appearance,
    /// A theme of its own for the menu bar and its menus and panels (issue
    /// #54). `None`, the default, gives it the dock's `appearance`.
    pub menu_bar_appearance: Option<Appearance>,
    /// A folder shown at the right of the dock whose contents open as a
    /// menu, with a submenu for each folder inside, like a Windows 10 taskbar
    /// toolbar. Only one: the user arranges the folder as they like.
    pub shortcuts_folder: Option<String>,
    // Retired switches, whose saved values are ignored: the attention
    // indicator follows Windows' own "Show badges on taskbar apps"; icons
    // always bounce for attention; window previews always have a close
    // button.
}

/// Pinned apps the user gathered in one dock icon by dropping one on
/// another. Its `id` stands for it in `pinned`, in its place.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct DockGroup {
    pub id: String,
    pub apps: Vec<String>,
}

/// User-defined Start launcher category and its assigned app IDs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct CustomStartCategory {
    pub id: String,
    pub name: String,
    pub apps: Vec<String>,
}

/// Speed of the genie. Three steps, not a slider: a duration in milliseconds
/// would ask the user to guess, and these three cover what anyone asked for.
/// The screen edge the dock sits on: the three macOS offers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DockPosition {
    Left,
    Right,
    /// Also what an unknown value from a newer version reads as (serde
    /// needs this fallback last).
    #[default]
    #[serde(other)]
    Bottom,
}

/// Which mascot comes out for the moments worth it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MascotCharacter {
    Crab,
    Cat,
    Fox,
    Capybara,
    Mochi,
    Girl,
    /// Santa. Also what an unknown value from a newer version reads
    /// as (serde needs the fallback variant last).
    #[default]
    #[serde(other)]
    Santa,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GenieSpeed {
    Faster,
    Normal,
    /// Also what an unknown value from a newer version reads as (serde needs
    /// the fallback variant last).
    #[default]
    #[serde(other)]
    Fast,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DockDensity {
    Compact,
    Spacious,
    #[default]
    #[serde(other)]
    Normal,
}

impl DockDensity {
    /// Icon spacing and inner padding, in logical pixels, independent of icon size.
    #[must_use]
    pub const fn spacing(self) -> (f32, f32) {
        match self {
            Self::Compact => (8.0, 6.0),
            Self::Normal => (12.0, 9.0),
            Self::Spacious => (16.0, 12.0),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DockAutoHideSpeed {
    Smooth,
    #[default]
    Fast,
    #[serde(other)]
    Normal,
}

impl DockAutoHideSpeed {
    /// Frequency of the existing critically damped slide spring; dwell is unchanged.
    #[must_use]
    pub const fn omega(self) -> f32 {
        match self {
            Self::Smooth => 16.0,
            Self::Normal => 24.0,
            Self::Fast => 36.0,
        }
    }
}

impl GenieSpeed {
    /// How long one genie flight lasts, minimizing or restoring.
    #[must_use]
    pub fn seconds(self) -> f32 {
        match self {
            Self::Normal => 0.5,
            Self::Fast => 0.35,
            Self::Faster => 0.25,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IslandStyle {
    /// Compact rounded bubble placed next to the right-side status indicators.
    Bubble,
    /// Centered curved notch hanging from the top of the menu bar.
    #[default]
    #[serde(other)]
    Notch,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Es,
    En,
    Fr,
    Zh,
    Hi,
    Ar,
    Bn,
    Pt,
    Ru,
    Tr,
    /// Follow the Windows display language. Also what a language added by a
    /// newer version reads as, so the file stays valid for older versions
    /// (serde requires this fallback to be the last variant).
    #[default]
    #[serde(other)]
    Auto,
}

/// The themes Settings offers, as macOS offers its appearances. Every glass
/// theme falls back to a solid one while Windows has transparency off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    Light,
    Dark,
    /// Diffuse glass following Windows' light or dark palette.
    Frosted,
    /// Barely tinted glass with a bright rim. Light content.
    Clear,
    /// Neutral lens-like glass. Older Aurora preferences migrate on read.
    #[serde(rename = "liquidGlass", alias = "aurora")]
    LiquidGlass,
    /// Follow Windows' light or dark mode. Also what a theme added by a newer
    /// version reads as (serde needs this fallback last).
    #[default]
    #[serde(other)]
    Auto,
}

/// Placement slot for Dock widgets (Weather card and Dock Clock).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DockWidgetPosition {
    /// Pinned at the far start/left (or top on vertical docks) corner of the monitor.
    FarLeft,
    /// Attached to the leading/left end of the Dock glass bar before app icons.
    DockLeft,
    /// Pinned at the far end/right (or bottom on vertical docks) corner of the monitor.
    FarRight,
    /// Attached to the trailing/right end of the Dock glass bar after folders/trash.
    /// Placed last because serde requires `#[serde(other)]` to be the final variant.
    #[default]
    #[serde(other)]
    DockRight,
}

pub const ICON_SIZE_RANGE: (u32, u32) = (24, 96);
pub const DOCK_EDGE_GAP_RANGE: (u32, u32) = (0, 32);
pub const MAX_MAGNIFIED_SIZE: u32 = 160;
pub const START_MENU_CATEGORY_LIMIT_RANGE: (u32, u32) = (3, 24);
pub const ALT_TAB_COLUMNS_RANGE: (u32, u32) = (2, 8);

pub(crate) fn sanitize_custom_categories(
    categories: Vec<CustomStartCategory>,
) -> Vec<CustomStartCategory> {
    categories
        .into_iter()
        .filter_map(|mut category| {
            let id = category.id.trim().to_owned();
            let name = category.name.trim().to_owned();
            if id.is_empty() || name.is_empty() {
                return None;
            }
            category.id = id;
            category.name = name;
            Some(category)
        })
        .collect()
}

pub(crate) fn sanitize_hidden_categories(categories: Vec<String>) -> Vec<String> {
    let mut cleaned = Vec::new();
    for category in categories {
        let key = category.trim().to_ascii_lowercase();
        if matches!(
            key.as_str(),
            "productivity" | "developer" | "creativity" | "utilities" | "other"
        ) && !cleaned.iter().any(|existing| existing == &key)
        {
            cleaned.push(key);
        }
    }
    cleaned
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WeatherLocationMode {
    #[default]
    Auto,
    City,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WeekStart {
    Sunday,
    #[default]
    #[serde(other)]
    Monday,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StartMenuLayout {
    Categories,
    #[default]
    #[serde(other)]
    Grid,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StartMenuSize {
    Compact,
    Large,
    #[default]
    #[serde(other)]
    Normal,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WeatherTemperatureUnit {
    Fahrenheit,
    #[default]
    #[serde(other)]
    Celsius,
}

impl WeatherTemperatureUnit {
    pub fn convert_celsius(self, value: f32) -> f32 {
        match self {
            Self::Celsius => value,
            Self::Fahrenheit => value * 1.8 + 32.0,
        }
    }
    pub const fn symbol(self) -> &'static str {
        match self {
            Self::Celsius => "°C",
            Self::Fahrenheit => "°F",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeatherCity {
    pub label: String,
    pub latitude_e2: i32,
    pub longitude_e2: i32,
    /// IANA zone from the city lookup, when available. Older saved cities remain valid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
}

impl std::fmt::Debug for WeatherCity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WeatherCity(redacted)")
    }
}

impl WeatherCity {
    pub fn from_degrees(label: String, latitude: f64, longitude: f64) -> Option<Self> {
        let (latitude_e2, longitude_e2) = coarse_weather_coordinates(latitude, longitude)?;
        let city = Self {
            label,
            latitude_e2,
            longitude_e2,
            timezone: None,
        };
        city.valid().then_some(city)
    }

    pub fn valid(&self) -> bool {
        !self.label.trim().is_empty()
            && self.label.chars().count() <= 160
            && !self.label.chars().any(char::is_control)
            && (-9000..=9000).contains(&self.latitude_e2)
            && (-18000..=18000).contains(&self.longitude_e2)
    }
}

/// Approximate location only. No precise coordinate, location history or
/// device identifier is kept. The timestamp is the Windows fix's UTC time.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeatherLocation {
    pub latitude_e2: i32,
    pub longitude_e2: i32,
    pub updated_at: u64,
}

impl std::fmt::Debug for WeatherLocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WeatherLocation(approximate, redacted)")
    }
}

impl WeatherLocation {
    pub fn from_degrees(latitude: f64, longitude: f64, updated_at: u64) -> Option<Self> {
        let (latitude_e2, longitude_e2) = coarse_weather_coordinates(latitude, longitude)?;
        let location = Self {
            latitude_e2,
            longitude_e2,
            updated_at,
        };
        location.valid().then_some(location)
    }

    pub fn valid(self) -> bool {
        (-9000..=9000).contains(&self.latitude_e2)
            && (-18000..=18000).contains(&self.longitude_e2)
            && self.updated_at > 0
            && self.updated_at < 253_402_300_800
    }
}

pub const START_MENU_PINNED_MAX_RANGE: (u32, u32) = (0, 42);

fn sanitize_pinned_max(value: u32) -> u32 {
    if value == 0 {
        0
    } else {
        value.clamp(1, START_MENU_PINNED_MAX_RANGE.1)
    }
}

fn parse_hex_rgb(value: &str) -> Option<(u8, u8, u8)> {
    let hex = value.trim().strip_prefix('#').unwrap_or(value.trim());
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some((r, g, b))
}

pub(crate) fn sanitize_hex_color(value: Option<String>) -> Option<String> {
    value
        .as_deref()
        .and_then(parse_hex_rgb)
        .map(|(r, g, b)| format!("#{r:02x}{g:02x}{b:02x}"))
}

fn coarse_weather_coordinates(latitude: f64, longitude: f64) -> Option<(i32, i32)> {
    (latitude.is_finite()
        && longitude.is_finite()
        && (-90.0..=90.0).contains(&latitude)
        && (-180.0..=180.0).contains(&longitude))
    .then(|| {
        (
            (latitude * 100.0).round() as i32,
            (longitude * 100.0).round() as i32,
        )
    })
}

impl Config {
    /// Parses a hex RGB string (`#RRGGBB` or `RRGGBB`) into `(r, g, b)`.
    #[must_use]
    pub fn parse_hex_rgb(value: &str) -> Option<(u8, u8, u8)> {
        parse_hex_rgb(value)
    }

    pub fn display_weather_city(&self) -> Option<&WeatherCity> {
        match self.weather_location_mode {
            WeatherLocationMode::City => self.weather_city.as_ref(),
            WeatherLocationMode::Auto => self.weather_auto_city.as_ref().filter(|city| {
                self.weather_location.is_some_and(|loc| {
                    loc.latitude_e2 == city.latitude_e2 && loc.longitude_e2 == city.longitude_e2
                })
            }),
        }
    }

    pub fn selected_weather_city(&self) -> Option<&WeatherCity> {
        (self.weather_location_mode == WeatherLocationMode::City)
            .then_some(self.weather_city.as_ref())
            .flatten()
    }

    pub fn weather_coordinates(&self) -> Option<(i32, i32)> {
        match self.weather_location_mode {
            WeatherLocationMode::Auto => self
                .weather_location
                .map(|loc| (loc.latitude_e2, loc.longitude_e2)),
            WeatherLocationMode::City => self
                .weather_city
                .as_ref()
                .map(|city| (city.latitude_e2, city.longitude_e2)),
        }
    }

    /// Either policy needs a reveal strip and leaves maximized windows the full work area.
    pub fn hides_automatically(&self) -> bool {
        self.auto_hide || self.smart_hide
    }

    /// Brings out-of-range values (a hand-edited file) back into range.
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.icon_size = self.icon_size.clamp(ICON_SIZE_RANGE.0, ICON_SIZE_RANGE.1);
        self.dock_edge_gap = self
            .dock_edge_gap
            .clamp(DOCK_EDGE_GAP_RANGE.0, DOCK_EDGE_GAP_RANGE.1);
        self.dock_monitor = self.dock_monitor.filter(|id| {
            !id.trim().is_empty() && id.len() <= 512 && !id.chars().any(char::is_control)
        });
        self.dock_hiding_background = sanitize_hex_color(self.dock_hiding_background);
        self.dock_hiding_opacity = self.dock_hiding_opacity.map(|v| v.min(100));
        self.menu_bar_hiding_background = sanitize_hex_color(self.menu_bar_hiding_background);
        self.menu_bar_hiding_opacity = self.menu_bar_hiding_opacity.map(|v| v.min(100));
        self.magnified_size = self
            .magnified_size
            .clamp(self.icon_size, MAX_MAGNIFIED_SIZE);
        self.shortcuts_folder = self
            .shortcuts_folder
            .map(|folder| folder.trim().to_owned())
            .filter(|folder| !folder.is_empty());
        self.menu_bar_clock_target = self
            .menu_bar_clock_target
            .map(|target| target.trim().to_owned())
            .filter(|target| !target.is_empty());
        self.weather_location = self.weather_location.filter(|location| location.valid());
        self.weather_city = self.weather_city.filter(WeatherCity::valid);
        self.weather_auto_city = self.weather_auto_city.filter(|city| {
            city.valid()
                && self.weather_location.is_some_and(|loc| {
                    loc.latitude_e2 == city.latitude_e2 && loc.longitude_e2 == city.longitude_e2
                })
        });
        self.start_menu_category_limit = if self.start_menu_category_limit == 0 {
            6
        } else {
            self.start_menu_category_limit.clamp(
                START_MENU_CATEGORY_LIMIT_RANGE.0,
                START_MENU_CATEGORY_LIMIT_RANGE.1,
            )
        };
        self.start_menu_pinned_max = sanitize_pinned_max(self.start_menu_pinned_max);
        self.start_menu_custom_categories =
            sanitize_custom_categories(self.start_menu_custom_categories);
        self.start_menu_hidden_categories =
            sanitize_hidden_categories(self.start_menu_hidden_categories);
        self.alt_tab_max_columns = if self.alt_tab_max_columns == 0 {
            5
        } else {
            self.alt_tab_max_columns
                .clamp(ALT_TAB_COLUMNS_RANGE.0, ALT_TAB_COLUMNS_RANGE.1)
        };
        self
    }

    /// Scale of the icon under the cursor (1.0 = no magnification).
    #[must_use]
    pub fn max_scale(&self) -> f32 {
        if self.magnification {
            self.magnified_size as f32 / self.icon_size as f32
        } else {
            1.0
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            pinned: Vec::new(),
            groups: Vec::new(),
            recent: Vec::new(),
            taskbar_pins: None,
            auto_hide: false,
            smart_hide: true,
            icon_size: 48,
            dock_monitor: None,
            dock_edge_gap: 8,
            magnification: true,
            dock_position: DockPosition::Bottom,
            dock_density: DockDensity::Normal,
            dock_auto_hide_speed: DockAutoHideSpeed::Fast,
            show_start: true,
            show_trash: true,
            show_downloads: true,
            pin_explorer: true,
            magnified_size: 77,
            genie: true,
            genie_speed: GenieSpeed::Fast,
            show_minimized: false,
            show_other_workspaces: false,
            jump_lists: true,
            dock_media_controls: true,
            dock_hiding_background: None,
            dock_hiding_opacity: None,
            dock_sync_taskbar_pins: false,
            dock_hide_system_hosts: true,
            menu_bar_keep_windows_below: true,
            menu_bar_hiding_background: None,
            menu_bar_hiding_opacity: None,
            menu_bar_right_items: MenuBarRightItemsConfig::default(),
            menu_bar: true,
            menu_bar_auto_hide: false,
            menu_bar_smart_hide: false,
            ai_usage: true,
            menu_bar_music: true,
            menu_bar_island_style: IslandStyle::Notch,
            menu_bar_island_hover_expand: false,
            menu_bar_notifications: false,
            menu_bar_notification_center: true,
            notifications_custom_toasts: true,
            notification_center_show_notifications: true,
            notification_center_show_calendar: true,
            notification_center_show_focus: true,
            notification_center_week_start: WeekStart::Monday,
            notification_center_appearance: None,
            start_menu_custom: true,
            start_menu_layout: StartMenuLayout::Grid,
            start_menu_size: StartMenuSize::Normal,
            start_menu_show_search: true,
            start_menu_prioritize_frequent: true,
            start_menu_show_pinned: true,
            start_menu_show_footer: true,
            start_menu_category_show_all: false,
            start_menu_category_limit: 6,
            start_menu_custom_categories: Vec::new(),
            start_menu_hidden_categories: Vec::new(),
            start_menu_direct_uninstall: false,
            start_menu_pinned_scroll: true,
            start_menu_pinned_max: 0,
            start_menu_pinned: None,
            start_menu_context_menu: StartContextMenuConfig::default(),
            start_menu_appearance: None,
            menu_bar_control_center: true,
            control_center_show_media: true,
            control_center_appearance: None,
            alt_tab_custom: true,
            alt_tab_show_thumbnails: true,
            alt_tab_show_titles: true,
            alt_tab_max_columns: 5,
            alt_tab_appearance: None,
            win_tab_custom: true,
            win_tab_show_desktops: true,
            win_tab_show_thumbnails: true,
            win_tab_appearance: None,
            accessory_widget_on_click: true,
            accessory_widget_appearance: None,
            menu_bar_system_monitor: false,
            menu_bar_all_displays: true,
            menu_bar_clock_target: None,
            accessory_battery: false,
            weather: true,
            weather_position: DockWidgetPosition::DockRight,
            dock_clock: true,
            dock_clock_position: DockWidgetPosition::DockRight,
            weather_temperature_unit: WeatherTemperatureUnit::Celsius,
            weather_location: None,
            weather_auto_city: None,
            weather_location_mode: WeatherLocationMode::Auto,
            weather_city: None,
            show_indicators: true,
            show_recents: true,
            bounce_on_open: true,
            mascot: true,
            mascot_character: MascotCharacter::Santa,
            mascot_always_visible: true,
            mascot_break_reminder: false,
            check_updates: true,
            auto_update: true,
            language: Language::Auto,
            appearance: Appearance::Auto,
            menu_bar_appearance: None,
            shortcuts_folder: None,
        }
    }
}

/// Moves the settings folder from before the app was renamed to Muelle.
pub fn migrate_legacy_folder() {
    let roaming = PathBuf::from(env::var_os("APPDATA").unwrap_or_default());
    let (old, new) = (roaming.join("WinDock"), roaming.join("Muelle"));
    if old.is_dir() && !new.exists() {
        let _ = fs::rename(old, new);
    }
}

#[must_use]
pub fn default_path() -> PathBuf {
    PathBuf::from(env::var_os("APPDATA").unwrap_or_default())
        .join("Muelle")
        .join("config.json")
}

/// Reads the configuration. Returns `Ok(None)` if the file does not exist yet.
pub fn load(path: &Path) -> Result<Option<Config>, ConfigError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(ConfigError::Io {
                path: path.to_owned(),
                source,
            });
        }
    };
    // Notepad on older Windows 10 and PowerShell 5.1's UTF8 encoding start the
    // file with a byte order mark, which is not JSON.
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    serde_json::from_str(text)
        .map(|config: Config| Some(config.sanitized()))
        .map_err(|source| ConfigError::Parse {
            path: path.to_owned(),
            source,
        })
}

/// Replaces the configuration under the same lock used by incremental edits.
pub fn save(path: &Path, config: &Config) -> Result<(), ConfigError> {
    let _lock = lock_for_write(path)?;
    write_config(path, config)
}

/// Reads, changes and publishes one version while other writers wait. Readers
/// can still load the last complete version without acquiring the lock.
pub fn update(
    path: &Path,
    edit: impl FnOnce(Option<Config>) -> Result<Config, ConfigError>,
) -> Result<Config, ConfigError> {
    let _lock = lock_for_write(path)?;
    let saved = match load(path) {
        Ok(saved) => saved,
        // An unreadable file made every later save fail, so no setting could
        // change again (issue #98). Keep it for repair; start from defaults.
        Err(ConfigError::Parse { .. }) => {
            fs::rename(path, path.with_extension("json.corrupt")).map_err(|source| {
                ConfigError::Io {
                    path: path.to_owned(),
                    source,
                }
            })?;
            None
        }
        Err(error) => return Err(error),
    };
    let config = edit(saved)?.sanitized();
    write_config(path, &config)?;
    Ok(config)
}

/// Updates only preferences explicitly changed in Settings. The roster and
/// schema version belong to the dock and may have changed since Settings opened.
pub fn update_preferences(
    path: &Path,
    patch: serde_json::Map<String, serde_json::Value>,
) -> Result<Config, ConfigError> {
    update(path, |saved| {
        let mut fields = serde_json::to_value(saved.unwrap_or_default())?;
        if let Some(fields) = fields.as_object_mut() {
            for (key, value) in patch {
                if fields.contains_key(&key)
                    && !matches!(
                        key.as_str(),
                        "version" | "pinned" | "groups" | "recent" | "taskbarPins"
                    )
                {
                    fields.insert(key, value);
                }
            }
        }
        serde_json::from_value(fields).map_err(|source| ConfigError::Parse {
            path: path.to_owned(),
            source,
        })
    })
}

fn lock_for_write(path: &Path) -> Result<File, ConfigError> {
    let io_error = |source| ConfigError::Io {
        path: path.to_owned(),
        source,
    };
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).map_err(io_error)?;
    }
    // Lock a separate file so the atomic rename cannot replace the lock.
    // Closing the handle releases it, including when a process exits.
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("json.lock"))
        .map_err(io_error)?;
    let start = Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(TryLockError::WouldBlock) if start.elapsed() < Duration::from_millis(80) => {
                thread::sleep(Duration::from_millis(4));
            }
            Err(TryLockError::WouldBlock) => {
                return Err(io_error(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "Settings and the Dock are both saving the configuration",
                )));
            }
            Err(TryLockError::Error(error)) => return Err(io_error(error)),
        }
    }
}

fn write_config(path: &Path, config: &Config) -> Result<(), ConfigError> {
    let io_error = |source| ConfigError::Io {
        path: path.to_owned(),
        source,
    };
    let temporary = path.with_extension("json.tmp");
    let text = serde_json::to_string_pretty(config)?;
    // Reach the disk before the rename publishes it: after a power cut, a
    // renamed file whose data was still cached can come back empty or zeroed.
    let mut file = File::create(&temporary).map_err(io_error)?;
    file.write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(io_error)?;
    drop(file);
    let start = Instant::now();
    loop {
        match fs::rename(&temporary, path) {
            Ok(()) => return Ok(()),
            // Windows can report ACCESS_DENIED as well as SHARING/LOCK_VIOLATION
            // while a scanner/reader briefly omits FILE_SHARE_DELETE. Retry only
            // publication, under the writer lock; never remove the saved file.
            Err(error)
                if cfg!(windows)
                    && matches!(error.raw_os_error(), Some(5 | 32 | 33))
                    && start.elapsed() < Duration::from_millis(80) =>
            {
                thread::sleep(Duration::from_millis(4));
            }
            Err(error) => return Err(io_error(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn automatic_city_tracks_its_fix_without_overriding_the_manual_city()
    -> Result<(), serde_json::Error> {
        let mut config: super::Config = serde_json::from_str(
            r#"{
            "weatherLocation":{"latitudeE2":-1205,"longitudeE2":-7704,"updatedAt":1},
            "weatherAutoCity":{"label":"Lima","latitudeE2":-1205,"longitudeE2":-7704},
            "weatherCity":{"label":"Lisboa","latitudeE2":3872,"longitudeE2":-914}
        }"#,
        )?;
        assert_eq!(
            config
                .display_weather_city()
                .map(|city| city.label.as_str()),
            Some("Lima")
        );
        config.weather_location_mode = super::WeatherLocationMode::City;
        assert_eq!(
            config
                .display_weather_city()
                .map(|city| city.label.as_str()),
            Some("Lisboa")
        );
        config.weather_location_mode = super::WeatherLocationMode::Auto;
        config.weather_location = super::WeatherLocation::from_degrees(1.0, 1.0, 2);
        assert!(
            config.display_weather_city().is_none(),
            "moving must never retain the wrong city name"
        );
        let config = config.sanitized();
        assert!(config.weather_auto_city.is_none());
        assert_eq!(
            config.weather_city.as_ref().map(|city| city.label.as_str()),
            Some("Lisboa")
        );
        assert!(!format!("{config:?}").contains("Lisboa"));
        Ok(())
    }
    #[test]
    fn temperature_units_preserve_old_defaults_and_round_trip() -> Result<(), serde_json::Error> {
        use super::WeatherTemperatureUnit::{Celsius, Fahrenheit};
        let mut config: super::Config =
            serde_json::from_str(r#"{"weather":false,"language":"es"}"#)?;
        assert_eq!(config.weather_temperature_unit, Celsius);
        assert!(!config.weather);
        config.weather_temperature_unit = Fahrenheit;
        let saved = serde_json::to_string(&config)?;
        assert!(saved.contains(r#""weatherTemperatureUnit":"fahrenheit""#));
        assert_eq!(serde_json::from_str::<super::Config>(&saved)?, config);
        assert_eq!(
            serde_json::from_str::<super::Config>(r#"{"weatherTemperatureUnit":"kelvin"}"#)?
                .weather_temperature_unit,
            Celsius
        );
        for (c, f) in [(0.0, 32.0), (100.0, 212.0), (-40.0, -40.0)] {
            assert!((Fahrenheit.convert_celsius(c) - f).abs() < 0.001);
            assert_eq!(Celsius.convert_celsius(c), c);
        }
        Ok(())
    }

    #[test]
    fn weather_city_is_explicit_preserves_auto_fix_and_validates_saved_data()
    -> Result<(), serde_json::Error> {
        let mut config: super::Config = serde_json::from_str("{}")?;
        assert_eq!(
            config.weather_location_mode,
            super::WeatherLocationMode::Auto
        );
        config.weather_location = super::WeatherLocation::from_degrees(38.72, -9.14, 1);
        let automatic = config.weather_coordinates();
        config.weather_city = Some(super::WeatherCity {
            label: "Lima, Perú".into(),
            latitude_e2: -1205,
            longitude_e2: -7704,
            timezone: None,
        });
        assert_eq!(config.weather_coordinates(), automatic);
        assert!(config.selected_weather_city().is_none());
        config.weather_location_mode = super::WeatherLocationMode::City;
        assert_eq!(config.weather_coordinates(), Some((-1205, -7704)));
        let round_trip: super::Config = serde_json::from_str(&serde_json::to_string(&config)?)?;
        assert_eq!(config, round_trip);
        config.weather_location_mode = super::WeatherLocationMode::Auto;
        assert_eq!(config.weather_coordinates(), automatic);
        if let Some(city) = config.weather_city.as_mut() {
            city.label.push('\n');
        }
        config = config.sanitized();
        assert!(config.weather_city.is_none());
        config.weather_location_mode = super::WeatherLocationMode::City;
        assert!(
            config.weather_coordinates().is_none(),
            "manual mode never falls back to Windows"
        );
        assert!(!format!("{config:?}").contains("1205"));
        Ok(())
    }
    #[test]
    fn weather_is_enabled_by_default_and_saves_only_a_valid_coarse_fix()
    -> Result<(), serde_json::Error> {
        let older: super::Config = serde_json::from_str("{}")?;
        assert!(older.weather && older.weather_location.is_none());
        let disabled: super::Config = serde_json::from_str(r#"{"weather":false}"#)?;
        assert!(!disabled.weather);
        let location = super::WeatherLocation::from_degrees(38.72237, -9.13931, 1_795_680_000);
        let Some(location) = location else {
            panic!("valid weather coordinate");
        };
        assert_eq!(location.latitude_e2, 3872);
        assert_eq!(location.longitude_e2, -914);
        assert!(!format!("{location:?}").contains("3872"));
        assert!(super::WeatherLocation::from_degrees(f64::NAN, 0.0, 1).is_none());
        let invalid: super::Config = serde_json::from_str(
            r#"{"weather":true,"weatherLocation":{"latitudeE2":9001,"longitudeE2":0,"updatedAt":1}}"#,
        )?;
        assert!(invalid.sanitized().weather_location.is_none());
        Ok(())
    }
    use super::*;

    #[test]
    fn retired_bluetooth_visibility_does_not_override_system_status()
    -> Result<(), serde_json::Error> {
        for old in [false, true] {
            let config: Config = serde_json::from_value(
                serde_json::json!({"menuBarBluetooth": old, "showStart": false}),
            )?;
            assert!(!config.show_start);
            assert!(
                serde_json::to_value(config)?
                    .get("menuBarBluetooth")
                    .is_none()
            );
        }
        Ok(())
    }

    #[test]
    fn other_workspaces_are_opt_in_and_preserved_when_saving() -> Result<(), serde_json::Error> {
        let legacy: Config = serde_json::from_str("{}")?;
        assert!(!legacy.show_other_workspaces);
        let enabled: Config = serde_json::from_str(r#"{"showOtherWorkspaces":true}"#)?;
        let restored: Config = serde_json::from_str(&serde_json::to_string(&enabled)?)?;
        assert!(restored.show_other_workspaces);
        Ok(())
    }

    #[test]
    fn new_installs_use_intelligent_hiding_and_existing_modes_are_preserved()
    -> Result<(), serde_json::Error> {
        let fresh = Config::default();
        assert!(!fresh.auto_hide && fresh.smart_hide);
        let round_trip: Config = serde_json::from_str(&serde_json::to_string(&fresh)?)?;
        assert_eq!(round_trip, fresh);
        for (json, auto, smart) in [
            (r#"{}"#, false, false),
            (r#"{"autoHide":false}"#, false, false),
            (r#"{"autoHide":true}"#, true, false),
            (r#"{"auto_hide":true}"#, true, false),
            (r#"{"autoHide":false,"smartHide":false}"#, false, false),
            (r#"{"autoHide":false,"smartHide":true}"#, false, true),
            (r#"{"autoHide":true,"smartHide":true}"#, true, true),
        ] {
            let existing: Config = serde_json::from_str(json)?;
            assert_eq!(
                (existing.auto_hide, existing.smart_hide),
                (auto, smart),
                "{json}"
            );
        }
        Ok(())
    }

    #[test]
    fn legacy_visible_mode_and_retired_banner_preferences_are_preserved()
    -> Result<(), serde_json::Error> {
        let old: Config = serde_json::from_value(serde_json::json!({
            "notifications": true, "notificationPosition": "top-right",
            "notificationDuration": 5, "notificationDnd": true,
            "notificationBadges": false, "autoHide": false,
            "notificationBounce": false, "showPreviewCloseButton": false
        }))?;
        assert!(!old.smart_hide && !old.hides_automatically());
        let saved = serde_json::to_value(&old)?;
        assert!(saved.get("notifications").is_none());
        assert!(saved.get("notificationBadges").is_none());
        assert!(saved.get("notificationBounce").is_none());
        assert!(saved.get("showPreviewCloseButton").is_none());
        assert_eq!(saved.get("smartHide"), Some(&serde_json::json!(false)));
        Ok(())
    }

    #[test]
    fn explicitly_enabled_intelligent_hiding_survives_round_trip() -> Result<(), serde_json::Error>
    {
        let enabled: Config = serde_json::from_str(r#"{"smartHide":true,"autoHide":false}"#)?;
        let restored: Config = serde_json::from_str(&serde_json::to_string(&enabled)?)?;
        assert!(restored.smart_hide && restored.hides_automatically());
        Ok(())
    }

    #[test]
    fn older_configs_use_the_fast_default_dock_speed() -> Result<(), serde_json::Error> {
        let config: Config = serde_json::from_str(r#"{"iconSize":64}"#)?;
        assert!(
            config.show_start && config.show_trash && config.show_downloads && config.pin_explorer
        );
        assert_eq!(config.dock_density.spacing(), (12.0, 9.0));
        assert_eq!(config.dock_auto_hide_speed, DockAutoHideSpeed::Fast);
        assert_eq!(
            Config::default().dock_auto_hide_speed,
            DockAutoHideSpeed::Fast
        );
        Ok(())
    }

    #[test]
    fn dock_preferences_round_trip_and_unknown_presets_fall_back() -> Result<(), serde_json::Error>
    {
        let config: Config = serde_json::from_str(
            r#"{
            "showStart":false,"showTrash":false,"showDownloads":false,"pinExplorer":false,
            "dockDensity":"compact","dockAutoHideSpeed":"fast"
        }"#,
        )?;
        assert!(
            !config.show_start
                && !config.show_trash
                && !config.show_downloads
                && !config.pin_explorer
        );
        assert_eq!(config.dock_density.spacing(), (8.0, 6.0));
        assert_eq!(config.dock_auto_hide_speed.omega(), 36.0);
        assert_eq!(
            serde_json::from_str::<Config>(&serde_json::to_string(&config)?)?,
            config
        );
        let unknown: Config =
            serde_json::from_str(r#"{"dockDensity":"future","dockAutoHideSpeed":"future"}"#)?;
        assert_eq!(unknown.dock_density, DockDensity::Normal);
        assert_eq!(unknown.dock_auto_hide_speed, DockAutoHideSpeed::Normal);
        Ok(())
    }

    fn scratch(name: &str) -> PathBuf {
        let folder = env::temp_dir().join(format!("muelle-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        folder.join("config.json")
    }

    #[test]
    fn load_should_return_none_when_file_is_missing() {
        assert_eq!(load(&scratch("missing")).ok(), Some(None));
    }

    #[test]
    fn save_then_load_should_round_trip() {
        let path = scratch("round-trip");
        let config = Config {
            pinned: vec!["explorer".into()],
            ..Config::default()
        };
        save(&path, &config).ok();
        assert_eq!(load(&path).ok(), Some(Some(config)));
    }

    #[test]
    fn settings_patch_keeps_dock_edits_made_since_opening() -> Result<(), ConfigError> {
        let path = scratch("settings-patch");
        let initial = Config::default();
        save(&path, &initial)?;
        update(&path, |saved| {
            let mut config = saved.unwrap_or_default();
            config.auto_hide = true;
            config.pinned.push("browser".into());
            Ok(config)
        })?;
        let patch = serde_json::Map::from_iter([
            ("iconSize".into(), 64.into()),
            ("pinned".into(), serde_json::Value::Array(Vec::new())),
        ]);
        let saved = update_preferences(&path, patch)?;
        assert!(saved.auto_hide);
        assert_eq!(saved.pinned, ["browser"]);
        assert_eq!(saved.icon_size, 64);
        Ok(())
    }

    #[test]
    fn accessory_monitoring_is_opt_in_and_its_preference_round_trips() -> Result<(), ConfigError> {
        let path = scratch("accessory-monitoring");
        assert!(!Config::default().accessory_battery);
        for enabled in [true, false] {
            let saved = update_preferences(
                &path,
                serde_json::Map::from_iter([("accessoryBattery".into(), enabled.into())]),
            )?;
            assert_eq!(saved.accessory_battery, enabled);
            assert_eq!(
                load(&path)?.map(|config| config.accessory_battery),
                Some(enabled)
            );
        }
        Ok(())
    }

    #[test]
    fn retired_status_overrides_are_ignored_without_changing_other_preferences()
    -> Result<(), ConfigError> {
        let path = scratch("retired-status-overrides");
        save(&path, &Config::default())?;
        for old in [serde_json::Value::Null, false.into(), true.into()] {
            let mut patch = serde_json::Map::from_iter([
                ("menuBarSearch".into(), old.clone()),
                ("menuBarTaskView".into(), old.clone()),
                ("menuBarWidgets".into(), old.clone()),
                ("menuBarBatteryPercent".into(), old),
                ("showStart".into(), false.into()),
                ("accessoryBattery".into(), true.into()),
            ]);
            // Exercise loading an existing file, then saving a Settings patch.
            fs::write(&path, serde_json::to_vec(&patch)?).map_err(|source| ConfigError::Io {
                path: path.clone(),
                source,
            })?;
            let loaded = load(&path)?.unwrap_or_default();
            assert!(!loaded.show_start && loaded.accessory_battery);
            patch.insert("iconSize".into(), 64.into());
            let saved = update_preferences(&path, patch)?;
            assert!(!saved.show_start && saved.accessory_battery);
            assert_eq!(saved.icon_size, 64);
            let json = serde_json::to_value(load(&path)?.unwrap_or_default())?;
            for key in [
                "menuBarSearch",
                "menuBarTaskView",
                "menuBarWidgets",
                "menuBarBatteryPercent",
            ] {
                assert!(json.get(key).is_none(), "retired override {key}");
            }
        }
        Ok(())
    }

    #[test]
    fn settings_patch_keeps_the_dock_groups() -> Result<(), ConfigError> {
        let path = scratch("settings-patch-groups");
        let group = DockGroup {
            id: "muelle:group:1".into(),
            apps: vec!["a".into(), "b".into()],
        };
        save(
            &path,
            &Config {
                pinned: vec![group.id.clone()],
                groups: vec![group.clone()],
                ..Config::default()
            },
        )?;
        let patch = serde_json::Map::from_iter([
            ("iconSize".into(), 64.into()),
            ("groups".into(), serde_json::Value::Array(Vec::new())),
        ]);
        let saved = update_preferences(&path, patch)?;
        assert_eq!(saved.groups, [group]);
        assert_eq!(saved.icon_size, 64);
        Ok(())
    }

    #[test]
    fn a_busy_writer_keeps_the_last_complete_configuration() -> Result<(), ConfigError> {
        let path = scratch("write-contention");
        let original = Config::default();
        save(&path, &original)?;
        let _writer = lock_for_write(&path)?;
        let result = update(&path, |_| panic!("contending writer cannot edit"));
        assert!(
            matches!(result, Err(ConfigError::Io { source, .. }) if source.kind() == io::ErrorKind::WouldBlock)
        );
        assert_eq!(load(&path)?, Some(original));
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn settings_save_survives_a_brief_windows_reader_blocking_replacement()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::os::windows::fs::OpenOptionsExt;
        let path = scratch("windows-reader");
        let initial = Config {
            pinned: vec!["editor".into()],
            ..Config::default()
        };
        save(&path, &initial)?;
        // Model a reader/scanner that permits read/write but omits FILE_SHARE_DELETE.
        let reader = File::options().read(true).share_mode(3).open(&path)?;
        let release = thread::spawn(move || {
            thread::sleep(Duration::from_millis(30));
            drop(reader);
        });
        let saved = update_preferences(
            &path,
            serde_json::Map::from_iter([("iconSize".into(), 64.into())]),
        );
        assert!(release.join().is_ok());
        let saved = saved?;
        assert_eq!(saved.icon_size, 64);
        assert_eq!(saved.pinned, initial.pinned);
        assert_eq!(load(&path)?, Some(saved));
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn persistent_replacement_failure_reports_the_cause_and_preserves_saved_preferences()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::os::windows::fs::OpenOptionsExt;
        let path = scratch("persistent-reader");
        let initial = Config::default();
        save(&path, &initial)?;
        let reader = File::options().read(true).share_mode(3).open(&path)?;
        let patch = || serde_json::Map::from_iter([("weather".into(), true.into())]);
        let error = update_preferences(&path, patch())
            .err()
            .ok_or("replacement must fail while the reader holds the saved file")?;
        assert!(error.to_string().contains("(os error 5)"));
        assert_eq!(load(&path)?, Some(initial));
        drop(reader);
        assert!(update_preferences(&path, patch())?.weather);
        Ok(())
    }

    #[test]
    fn a_byte_order_mark_does_not_make_a_valid_file_unreadable() -> Result<(), ConfigError> {
        // Notepad on older Windows 10 and PowerShell 5.1's UTF8 encoding add one.
        let path = scratch("bom");
        save(&path, &Config::default())?;
        let text = fs::read_to_string(&path).map_err(|source| ConfigError::Io {
            path: path.clone(),
            source,
        })?;
        fs::write(&path, format!("\u{feff}{text}")).map_err(|source| ConfigError::Io {
            path: path.clone(),
            source,
        })?;
        assert_eq!(load(&path)?, Some(Config::default()));
        Ok(())
    }

    #[test]
    fn an_unreadable_file_is_set_aside_instead_of_blocking_every_save()
    -> Result<(), Box<dyn std::error::Error>> {
        // Issue #98: an empty or zero-filled file (as a power cut can leave)
        // made every later save fail, so no setting could ever change.
        for (name, broken) in [
            ("empty", Vec::new()),
            ("zeros", vec![0u8; 512]),
            ("garbage", b"{\"iconSize\": 4".to_vec()),
        ] {
            let path = scratch(&format!("unreadable-{name}"));
            fs::create_dir_all(path.parent().ok_or("parent")?)?;
            fs::write(&path, &broken)?;
            assert!(matches!(load(&path), Err(ConfigError::Parse { .. })));
            let saved = update_preferences(
                &path,
                serde_json::Map::from_iter([("iconSize".into(), 64.into())]),
            )?;
            assert_eq!(saved.icon_size, 64);
            assert_eq!(load(&path)?, Some(saved));
            // The unreadable copy is kept for repair, never deleted.
            assert_eq!(fs::read(path.with_extension("json.corrupt"))?, broken);
        }
        Ok(())
    }

    #[test]
    fn load_fills_missing_fields_and_preserves_legacy_visibility() {
        let path = scratch("partial");
        save(&path, &Config::default()).ok();
        fs::write(&path, "{}").ok();
        assert_eq!(
            load(&path).ok(),
            Some(Some(Config {
                smart_hide: false,
                ..Config::default()
            }))
        );
    }

    #[test]
    fn load_should_give_older_files_the_new_behavior_defaults() {
        let path = scratch("before-behavior");
        save(&path, &Config::default()).ok();
        fs::write(&path, r#"{"version":1,"iconSize":56}"#).ok();
        let config = load(&path).ok().flatten().unwrap_or_default();
        assert_eq!(config.icon_size, 56);
        assert!(config.show_indicators && config.show_recents && config.bounce_on_open);
        assert!(config.check_updates);
        // Files from before automatic updates get them, like new installs.
        assert!(config.auto_update);
        assert!(config.ai_usage);
        assert!(config.menu_bar_music);
        assert!(!config.accessory_battery);
        assert!(!config.show_minimized);
        assert!(config.jump_lists);
    }

    #[test]
    fn load_should_read_dock_groups() {
        let path = scratch("groups");
        save(&path, &Config::default()).ok();
        fs::write(
            &path,
            r#"{"pinned":["a","muelle:group:1"],"groups":[{"id":"muelle:group:1","apps":["b","c"]}]}"#,
        )
        .ok();
        let config = load(&path).ok().flatten().unwrap_or_default();
        assert_eq!(
            config.groups,
            [DockGroup {
                id: "muelle:group:1".into(),
                apps: vec!["b".into(), "c".into()],
            }]
        );
    }

    #[test]
    fn load_should_read_show_minimized() {
        let path = scratch("show-minimized");
        save(&path, &Config::default()).ok();
        fs::write(&path, r#"{"showMinimized":true}"#).ok();
        let config = load(&path).ok().flatten().unwrap_or_default();
        assert!(config.show_minimized);
    }

    #[test]
    fn load_should_read_turned_off_update_checks() {
        let path = scratch("no-update-checks");
        save(&path, &Config::default()).ok();
        fs::write(&path, r#"{"checkUpdates":false}"#).ok();
        let config = load(&path).ok().flatten().unwrap_or_default();
        assert!(!config.check_updates);
    }

    #[test]
    fn load_should_read_the_behavior_settings() {
        let path = scratch("behavior");
        save(&path, &Config::default()).ok();
        fs::write(
            &path,
            r#"{"activeAppClick":"nothing","showRecents":false,"bounceOnOpen":false}"#,
        )
        .ok();
        let config = load(&path).ok().flatten().unwrap_or_default();
        assert!(!config.show_recents && !config.bounce_on_open);
    }

    #[test]
    fn supported_languages_round_trip_without_changing_other_settings()
    -> Result<(), serde_json::Error> {
        for (code, language) in [
            ("auto", Language::Auto),
            ("en", Language::En),
            ("es", Language::Es),
            ("fr", Language::Fr),
            ("zh", Language::Zh),
            ("hi", Language::Hi),
            ("ar", Language::Ar),
            ("bn", Language::Bn),
            ("pt", Language::Pt),
            ("ru", Language::Ru),
            ("tr", Language::Tr),
        ] {
            let value = serde_json::json!({"language": code, "iconSize": 56});
            let config: Config = serde_json::from_value(value)?;
            assert_eq!(config.language, language);
            assert_eq!(config.icon_size, 56);
            assert_eq!(serde_json::to_value(&config)?["language"], code);
        }
        Ok(())
    }

    #[test]
    fn load_should_read_french() {
        let path = scratch("french");
        save(&path, &Config::default()).ok();
        fs::write(&path, r#"{"language":"fr"}"#).ok();
        let config = load(&path).ok().flatten().unwrap_or_default();
        assert_eq!(config.language, Language::Fr);
    }

    #[test]
    fn load_should_read_an_unknown_language_as_auto() {
        let path = scratch("unknown-language");
        save(&path, &Config::default()).ok();
        fs::write(&path, r#"{"language":"de","iconSize":56}"#).ok();
        let config = load(&path).ok().flatten();
        assert_eq!(
            config.map(|config| (config.language, config.icon_size)),
            Some((Language::Auto, 56))
        );
    }

    #[test]
    fn load_should_read_the_shortcuts_folder() {
        let path = scratch("shortcuts-folder");
        save(&path, &Config::default()).ok();
        fs::write(&path, r#"{"shortcutsFolder":"D:\\Racc"}"#).ok();
        let config = load(&path).ok().flatten().unwrap_or_default();
        assert_eq!(config.shortcuts_folder.as_deref(), Some(r"D:\Racc"));
    }

    #[test]
    fn sanitized_should_forget_a_blank_shortcuts_folder() {
        let config = Config {
            shortcuts_folder: Some("  ".into()),
            ..Config::default()
        };
        assert_eq!(config.sanitized().shortcuts_folder, None);
    }

    #[test]
    fn the_menu_bar_stays_visible_unless_another_mode_is_chosen() -> Result<(), serde_json::Error> {
        let fresh = Config::default();
        assert!(!fresh.menu_bar_auto_hide && !fresh.menu_bar_smart_hide);
        let older: Config = serde_json::from_str(r#"{"menuBarAutoHide":true}"#)?;
        assert!(older.menu_bar_auto_hide && !older.menu_bar_smart_hide);
        let chosen: Config = serde_json::from_str(r#"{"menuBarSmartHide":true}"#)?;
        assert!(chosen.menu_bar_smart_hide);
        Ok(())
    }

    #[test]
    fn santa_is_enabled_by_default_without_replacing_saved_mascot_choices()
    -> Result<(), serde_json::Error> {
        assert_eq!(Config::default().mascot_character, MascotCharacter::Santa);
        assert!(Config::default().mascot);
        assert!(!Config::default().mascot_break_reminder);
        let saved: Config = serde_json::from_str(r#"{"mascot":false,"mascotCharacter":"crab"}"#)?;
        assert!(!saved.mascot);
        assert_eq!(saved.mascot_character, MascotCharacter::Crab);
        let santa: Config = serde_json::from_str(r#"{"mascotCharacter":"santa"}"#)?;
        assert_eq!(santa.mascot_character, MascotCharacter::Santa);
        let older: Config = serde_json::from_str("{}")?;
        assert_eq!(older.mascot_character, MascotCharacter::Santa);
        assert!(older.mascot_always_visible);
        let quiet: Config = serde_json::from_str(r#"{"mascotAlwaysVisible":false}"#)?;
        assert!(!quiet.mascot_always_visible);
        let cat: Config = serde_json::from_str(r#"{"mascotCharacter":"cat"}"#)?;
        assert_eq!(cat.mascot_character, MascotCharacter::Cat);
        let fox: Config = serde_json::from_str(r#"{"mascotCharacter":"fox"}"#)?;
        assert_eq!(fox.mascot_character, MascotCharacter::Fox);
        let capybara: Config = serde_json::from_str(r#"{"mascotCharacter":"capybara"}"#)?;
        assert_eq!(capybara.mascot_character, MascotCharacter::Capybara);
        let mochi: Config = serde_json::from_str(r#"{"mascotCharacter":"mochi"}"#)?;
        assert_eq!(mochi.mascot_character, MascotCharacter::Mochi);
        let girl: Config = serde_json::from_str(r#"{"mascotCharacter":"girl"}"#)?;
        assert_eq!(girl.mascot_character, MascotCharacter::Girl);
        // A mascot added by a newer version falls back to Santa.
        let newer: Config = serde_json::from_str(r#"{"mascotCharacter":"owl"}"#)?;
        assert_eq!(newer.mascot_character, MascotCharacter::Santa);
        assert_eq!(serde_json::to_value(MascotCharacter::Cat)?, "cat");
        Ok(())
    }

    #[test]
    fn the_menu_bar_is_on_every_display_unless_turned_off() -> Result<(), serde_json::Error> {
        assert!(Config::default().menu_bar_all_displays);
        let older: Config = serde_json::from_str("{}")?;
        assert!(older.menu_bar_all_displays);
        let chosen: Config = serde_json::from_str(r#"{"menuBarAllDisplays":false}"#)?;
        assert!(!chosen.menu_bar_all_displays);
        Ok(())
    }

    #[test]
    fn the_system_monitor_is_off_unless_chosen() -> Result<(), serde_json::Error> {
        assert!(!Config::default().menu_bar_system_monitor);
        let older: Config = serde_json::from_str("{}")?;
        assert!(!older.menu_bar_system_monitor);
        let chosen: Config = serde_json::from_str(r#"{"menuBarSystemMonitor":true}"#)?;
        assert!(chosen.menu_bar_system_monitor);
        Ok(())
    }

    #[test]
    fn the_clock_opens_notifications_and_the_bell_is_off_unless_chosen()
    -> Result<(), serde_json::Error> {
        let older: Config = serde_json::from_str(r#"{"iconSize":56}"#)?;
        assert!(!older.menu_bar_notifications);
        assert_eq!(older.menu_bar_clock_target, None);
        let chosen: Config = serde_json::from_str(
            r#"{"menuBarNotifications":true,"menuBarClockTarget":"C:\\Apps\\Calendar.lnk"}"#,
        )?;
        assert!(chosen.menu_bar_notifications);
        assert_eq!(
            chosen.menu_bar_clock_target.as_deref(),
            Some(r"C:\Apps\Calendar.lnk")
        );
        assert_eq!(
            serde_json::from_str::<Config>(&serde_json::to_string(&chosen)?)?,
            chosen
        );
        Ok(())
    }

    #[test]
    fn sanitized_should_forget_a_blank_clock_target() {
        let config = Config {
            menu_bar_clock_target: Some(" \t".into()),
            ..Config::default()
        };
        assert_eq!(config.sanitized().menu_bar_clock_target, None);
        let uri = Config {
            menu_bar_clock_target: Some(" outlookcal: ".into()),
            ..Config::default()
        };
        assert_eq!(
            uri.sanitized().menu_bar_clock_target.as_deref(),
            Some("outlookcal:")
        );
    }

    #[test]
    fn load_should_fail_on_invalid_json() {
        let path = scratch("invalid");
        save(&path, &Config::default()).ok();
        fs::write(&path, "esto no es json").ok();
        assert!(matches!(load(&path), Err(ConfigError::Parse { .. })));
    }

    #[test]
    fn dock_geometry_preferences_preserve_defaults_and_accept_small_icons()
    -> Result<(), serde_json::Error> {
        let old: Config = serde_json::from_str("{}")?;
        assert_eq!(old.dock_edge_gap, 8);
        assert!(old.dock_monitor.is_none());
        let config: Config =
            serde_json::from_str(r#"{"iconSize":24,"dockEdgeGap":999,"dockMonitor":"device-b"}"#)?;
        let config = config.sanitized();
        assert_eq!(config.icon_size, 24);
        assert_eq!(config.dock_edge_gap, 32);
        let saved: Config = serde_json::from_str(&serde_json::to_string(&config)?)?;
        assert_eq!(saved.dock_monitor.as_deref(), Some("device-b"));
        assert_eq!((saved.icon_size, saved.dock_edge_gap), (24, 32));
        let empty = Config {
            dock_monitor: Some(" \n".into()),
            ..Config::default()
        }
        .sanitized();
        assert!(empty.dock_monitor.is_none());
        Ok(())
    }

    #[test]
    fn sanitized_should_clamp_icon_size() {
        let config = Config {
            icon_size: 500,
            ..Config::default()
        };
        assert_eq!(config.sanitized().icon_size, ICON_SIZE_RANGE.1);
    }

    #[test]
    fn sanitized_should_never_magnify_below_the_icon_size() {
        let config = Config {
            icon_size: 80,
            magnified_size: 40,
            ..Config::default()
        };
        assert_eq!(config.sanitized().magnified_size, 80);
    }

    #[test]
    fn max_scale_should_be_one_when_magnification_is_off() {
        let config = Config {
            magnification: false,
            ..Config::default()
        };
        assert_eq!(config.max_scale(), 1.0);
    }

    #[test]
    fn genie_should_be_on_by_default() {
        assert!(Config::default().genie);
        assert_eq!(Config::default().genie_speed, GenieSpeed::Fast);
    }

    #[test]
    fn the_dock_stays_at_the_bottom_unless_moved() {
        for json in [r#"{}"#, r#"{"dockPosition":"top"}"#] {
            let config: Config = serde_json::from_str(json).unwrap_or_default();
            assert_eq!(config.dock_position, DockPosition::Bottom);
        }
        let left: Config = serde_json::from_str(r#"{"dockPosition":"left"}"#).unwrap_or_default();
        assert_eq!(left.dock_position, DockPosition::Left);
    }

    #[test]
    fn the_appearance_follows_windows_unless_chosen() {
        // Files from before the setting, and themes from newer versions.
        for json in [r#"{}"#, r#"{"appearance":"sepia"}"#] {
            let config: Config = serde_json::from_str(json).unwrap_or_default();
            assert_eq!(config.appearance, Appearance::Auto);
        }
        let frosted: Config =
            serde_json::from_str(r#"{"appearance":"frosted"}"#).unwrap_or_default();
        assert_eq!(frosted.appearance, Appearance::Frosted);
    }

    #[test]
    fn the_menu_bar_shares_the_dock_theme_unless_given_its_own() -> Result<(), serde_json::Error> {
        // Files from before the setting, and an explicit "same as the dock".
        for json in [
            r#"{"appearance":"aurora"}"#,
            r#"{"menuBarAppearance":null}"#,
        ] {
            let config: Config = serde_json::from_str(json)?;
            assert_eq!(config.menu_bar_appearance, None);
        }
        let own: Config =
            serde_json::from_str(r#"{"appearance":"aurora","menuBarAppearance":"dark"}"#)?;
        assert_eq!(
            (own.appearance, own.menu_bar_appearance),
            (Appearance::LiquidGlass, Some(Appearance::Dark))
        );
        assert_eq!(
            serde_json::from_str::<Config>(&serde_json::to_string(&own)?)?,
            own
        );
        // A theme from a newer version reads as automatic, as for the dock.
        let newer: Config = serde_json::from_str(r#"{"menuBarAppearance":"sepia"}"#)?;
        assert_eq!(newer.menu_bar_appearance, Some(Appearance::Auto));
        Ok(())
    }

    #[test]
    fn aurora_migrates_to_liquid_glass_for_both_surfaces() -> Result<(), serde_json::Error> {
        let old: Config = serde_json::from_str(
            r#"{"appearance":"aurora","menuBarAppearance":"aurora","iconSize":64}"#,
        )?;
        assert_eq!(old.appearance, Appearance::LiquidGlass);
        assert_eq!(old.menu_bar_appearance, Some(Appearance::LiquidGlass));
        assert_eq!(old.icon_size, 64);
        let saved = serde_json::to_value(&old)?;
        assert_eq!(saved["appearance"], "liquidGlass");
        assert_eq!(saved["menuBarAppearance"], "liquidGlass");
        assert_eq!(serde_json::from_value::<Config>(saved)?, old);
        Ok(())
    }

    #[test]
    fn genie_speed_defaults_to_fast_and_preserves_saved_choices() {
        let missing: Config = serde_json::from_str(r#"{}"#).unwrap_or_default();
        assert_eq!(missing.genie_speed, GenieSpeed::Fast);

        let unknown: Config = serde_json::from_str(r#"{"genieSpeed":"warp"}"#).unwrap_or_default();
        assert_eq!(unknown.genie_speed, GenieSpeed::Fast);

        let normal: Config = serde_json::from_str(r#"{"genieSpeed":"normal"}"#).unwrap_or_default();
        assert_eq!(normal.genie_speed, GenieSpeed::Normal);

        let fast: Config = serde_json::from_str(r#"{"genieSpeed":"fast"}"#).unwrap_or_default();
        assert_eq!(fast.genie_speed, GenieSpeed::Fast);

        let faster: Config = serde_json::from_str(r#"{"genieSpeed":"faster"}"#).unwrap_or_default();
        assert_eq!(faster.genie_speed, GenieSpeed::Faster);
        assert!(GenieSpeed::Faster.seconds() < GenieSpeed::Fast.seconds());
        assert!(GenieSpeed::Fast.seconds() < GenieSpeed::Normal.seconds());
    }

    #[test]
    fn load_should_read_files_written_before_camel_case_keys() {
        let path = scratch("legacy-keys");
        save(&path, &Config::default()).ok();
        fs::write(&path, r#"{"version":1,"pinned":["a"],"auto_hide":true}"#).ok();
        let loaded = load(&path).ok().flatten();
        assert_eq!(loaded.map(|config| config.auto_hide), Some(true));
    }

    #[test]
    fn dock_media_notification_center_and_start_menu_settings_default_and_round_trip()
    -> Result<(), serde_json::Error> {
        let config: Config = serde_json::from_str("{}")?;
        assert!(config.dock_media_controls);
        assert!(config.menu_bar_notification_center);
        assert!(config.notification_center_show_notifications);
        assert!(config.notification_center_show_calendar);
        assert!(config.notification_center_show_focus);
        assert_eq!(config.notification_center_week_start, WeekStart::Monday);
        assert_eq!(config.notification_center_appearance, None);
        assert!(config.start_menu_custom);
        assert_eq!(config.start_menu_layout, StartMenuLayout::Grid);
        assert_eq!(config.start_menu_size, StartMenuSize::Normal);
        assert!(config.start_menu_show_search);
        assert!(config.start_menu_show_pinned);
        assert!(config.start_menu_show_footer);
        assert_eq!(config.start_menu_appearance, None);

        let custom: Config = serde_json::from_str(
            r#"{
                "dockMediaControls": false,
                "menuBarNotificationCenter": false,
                "notificationCenterShowNotifications": true,
                "notificationCenterShowCalendar": false,
                "notificationCenterShowFocus": false,
                "notificationCenterWeekStart": "sunday",
                "notificationCenterAppearance": "liquidGlass",
                "startMenuCustom": false,
                "startMenuLayout": "categories",
                "startMenuSize": "large",
                "startMenuShowSearch": false,
                "startMenuShowPinned": false,
                "startMenuShowFooter": false,
                "startMenuAppearance": "dark"
            }"#,
        )?;
        assert!(!custom.dock_media_controls);
        assert!(!custom.menu_bar_notification_center);
        assert!(!custom.notification_center_show_calendar);
        assert!(!custom.notification_center_show_focus);
        assert_eq!(custom.notification_center_week_start, WeekStart::Sunday);
        assert_eq!(
            custom.notification_center_appearance,
            Some(Appearance::LiquidGlass)
        );
        assert!(!custom.start_menu_custom);
        assert_eq!(custom.start_menu_layout, StartMenuLayout::Categories);
        assert_eq!(custom.start_menu_size, StartMenuSize::Large);
        assert!(!custom.start_menu_show_search);
        assert!(!custom.start_menu_show_pinned);
        assert!(!custom.start_menu_show_footer);
        assert_eq!(custom.start_menu_appearance, Some(Appearance::Dark));

        let round_trip: Config = serde_json::from_str(&serde_json::to_string(&custom)?)?;
        assert_eq!(custom, round_trip);

        // Unknown enum values fall back cleanly to defaults.
        let future: Config = serde_json::from_str(
            r#"{"notificationCenterWeekStart":"sat","startMenuLayout":"masonry","startMenuSize":"mega"}"#,
        )?;
        assert_eq!(future.notification_center_week_start, WeekStart::Monday);
        assert_eq!(future.start_menu_layout, StartMenuLayout::Grid);
        assert_eq!(future.start_menu_size, StartMenuSize::Normal);

        // Category count slider bounds, show-all toggle, and custom categories sanitize cleanly.
        let cats = serde_json::from_str::<Config>(
            r#"{
                "startMenuCategoryShowAll": true,
                "startMenuCategoryLimit": 99,
                "startMenuCustomCategories": [
                    { "id": "  ", "name": "Empty", "apps": [] },
                    { "id": "games", "name": " Games ", "apps": ["minecraft.exe"] }
                ]
            }"#,
        )?
        .sanitized();
        assert!(cats.start_menu_category_show_all);
        assert_eq!(cats.start_menu_category_limit, 24);
        assert_eq!(cats.start_menu_custom_categories.len(), 1);
        assert_eq!(cats.start_menu_custom_categories[0].name, "Games");
        assert_eq!(
            cats.start_menu_custom_categories[0].apps,
            vec!["minecraft.exe"]
        );
        Ok(())
    }

    #[test]
    fn detailed_configs_initialize_all_seven_files_and_apply_live_diffs()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = env::temp_dir().join(format!("muelle-detailed-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let base_cfg = Config::default();
        let initial = DetailedConfigs::default();
        let loaded = DetailedConfigs::load_or_init_dir(&dir, &initial, &base_cfg);
        for section in CONFIG_SECTION_NAMES {
            assert!(
                dir.join(format!("{section}.json")).is_file(),
                "{section}.json created on init"
            );
        }
        assert!((loaded.dock.weather_hover_scale - 1.08).abs() < 0.001);
        assert!(loaded.control_center.enabled && loaded.alt_tab.custom_enabled);

        // User edits start.json and dock.json with out-of-range values and BOM.
        let mut next = loaded.clone();
        next.dock.weather_hover_scale = 2.0; // clamps to 1.25
        next.start.enable_pins = false;
        next.start.context_menu.uninstall = false;
        next.alt_tab.max_columns = 99; // clamps to 8
        next.save_all_to_dir(&dir)?;
        let raw_dock = fs::read_to_string(dir.join("dock.json"))?;
        fs::write(dir.join("dock.json"), format!("\u{feff}{raw_dock}"))?;
        // Malformed file must fall back to `loaded.calendar` rather than failing.
        fs::write(dir.join("calendar.json"), "{ invalid json")?;

        let reloaded = DetailedConfigs::load_or_init_dir(&dir, &loaded, &base_cfg);
        assert!((reloaded.dock.weather_hover_scale - 1.25).abs() < 0.001);
        assert_eq!(reloaded.alt_tab.max_columns, 8);
        assert_eq!(reloaded.calendar, loaded.calendar);

        let mut patched = base_cfg.clone();
        assert!(reloaded.apply_diff_to_config(&loaded, &mut patched));
        assert!(!patched.start_menu_show_pinned);
        assert!(!patched.start_menu_context_menu.uninstall);
        assert_eq!(patched.alt_tab_max_columns, 8);
        assert!(loaded.win_tab.custom_enabled && loaded.win_tab.show_desktops);

        // New Start Pinned scroll/max + hiding background/opacity + Menu Bar push-down sync.
        let custom = Config {
            dock_hiding_background: Some(" #1A2B3C ".to_owned()),
            dock_hiding_opacity: Some(140),
            menu_bar_keep_windows_below: false,
            menu_bar_hiding_background: Some("not-a-color".to_owned()),
            menu_bar_hiding_opacity: Some(55),
            start_menu_pinned_scroll: false,
            start_menu_pinned_max: 99,
            ..Default::default()
        };
        let sanitized = custom.sanitized();
        assert_eq!(sanitized.dock_hiding_background.as_deref(), Some("#1a2b3c"));
        assert_eq!(sanitized.dock_hiding_opacity, Some(100));
        assert!(!sanitized.menu_bar_keep_windows_below);
        assert_eq!(sanitized.menu_bar_hiding_background, None);
        assert_eq!(sanitized.menu_bar_hiding_opacity, Some(55));
        assert!(!sanitized.start_menu_pinned_scroll);
        assert_eq!(sanitized.start_menu_pinned_max, 42);
        assert_eq!(Config::parse_hex_rgb("#1a2b3c"), Some((0x1a, 0x2b, 0x3c)));

        let mut mirror = DetailedConfigs::default();
        mirror.sync_from_config(&sanitized);
        assert_eq!(mirror.dock.hiding_background.as_deref(), Some("#1a2b3c"));
        assert_eq!(mirror.dock.hiding_opacity, Some(100));
        assert!(!mirror.menubar.keep_windows_below);
        assert_eq!(mirror.menubar.hiding_opacity, Some(55));
        assert!(!mirror.start.pinned_scroll);
        assert_eq!(mirror.start.pinned_max, 42);

        let mut right_custom = sanitized.clone();
        right_custom.menu_bar_right_items.widgets = false;
        right_custom.menu_bar_right_items.task_view = false;
        right_custom.dock_hide_system_hosts = false;
        right_custom.weather_position = DockWidgetPosition::FarLeft;
        right_custom.dock_clock = false;
        right_custom.dock_clock_position = DockWidgetPosition::DockLeft;
        mirror.sync_from_config(&right_custom);
        assert!(Config::default().dock_hide_system_hosts);
        assert!(Config::default().dock_clock);
        assert_eq!(
            Config::default().weather_position,
            DockWidgetPosition::DockRight
        );
        assert_eq!(mirror.dock.weather_position, DockWidgetPosition::FarLeft);
        assert!(!mirror.dock.show_clock);
        assert_eq!(mirror.dock.clock_position, DockWidgetPosition::DockLeft);
        assert!(!mirror.dock.hide_system_hosts);
        assert!(!mirror.menubar.right_items.widgets);
        assert!(!mirror.menubar.right_items.task_view);
        assert!(mirror.menubar.right_items.network);

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
