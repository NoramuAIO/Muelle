//! Per-feature detailed live-reloadable JSON configs stored under `%APPDATA%\Muelle\configs\`.
//!
//! Each surface (`dock.json`, `menubar.json`, `calendar.json`, `start.json`,
//! `control_center.json`, `alt_tab.json`, `accessories.json`) can be edited
//! live on disk or directly from Settings without any Save button or restart.

use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{Appearance, Config, ConfigError, CustomStartCategory, DockWidgetPosition, WeekStart};

pub const CONFIG_SECTION_NAMES: [&str; 8] = [
    "dock",
    "menubar",
    "calendar",
    "start",
    "control_center",
    "alt_tab",
    "win_tab",
    "accessories",
];

/// Visibility toggles for individual status items on the right side of the
/// top Menu Bar (`configs/menubar.json` and `config.json`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct MenuBarRightItemsConfig {
    pub clock: bool,
    pub control_center: bool,
    pub privacy: bool,
    pub search: bool,
    pub bluetooth: bool,
    pub network: bool,
    pub sound: bool,
    pub battery: bool,
    pub accessories: bool,
    pub input_language: bool,
    pub tray_icons: bool,
    pub hidden_icons: bool,
    pub task_view: bool,
    pub widgets: bool,
}

impl Default for MenuBarRightItemsConfig {
    fn default() -> Self {
        Self {
            clock: true,
            control_center: true,
            privacy: true,
            search: true,
            bluetooth: true,
            network: true,
            sound: true,
            battery: true,
            accessories: true,
            input_language: true,
            tray_icons: true,
            hidden_icons: true,
            task_view: true,
            widgets: true,
        }
    }
}

/// Right-click context menu items shown for apps inside Muelle's Start menu
/// and Category detail widget.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct StartContextMenuConfig {
    pub open: bool,
    pub run_as_admin: bool,
    pub pin_to_start: bool,
    pub pin_to_dock: bool,
    pub create_desktop_shortcut: bool,
    pub uninstall: bool,
}

impl Default for StartContextMenuConfig {
    fn default() -> Self {
        Self {
            open: true,
            run_as_admin: true,
            pin_to_start: true,
            pin_to_dock: true,
            create_desktop_shortcut: true,
            uninstall: true,
        }
    }
}

/// Detailed Dock visual, weather-hover, and media-card configuration (`configs/dock.json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct DockDetailedConfig {
    /// Subtle hover zoom applied when pointing at the Dock weather widget (`1.0..=1.25`).
    pub weather_hover_scale: f32,
    pub weather_hover_ms: u32,
    pub corner_radius_px: f32,
    pub glass_opacity: f32,
    pub magnification_range_px: f32,
    pub icon_gap_multiplier: f32,
    pub media_card_width_px: f32,
    pub media_card_height_px: f32,
    pub media_card_radius_px: f32,
    pub show_separators: bool,
    pub hiding_background: Option<String>,
    pub hiding_opacity: Option<u8>,
    pub sync_taskbar_pins: bool,
    pub hide_system_hosts: bool,
    pub weather_position: DockWidgetPosition,
    pub show_clock: bool,
    pub clock_position: DockWidgetPosition,
}

impl Default for DockDetailedConfig {
    fn default() -> Self {
        Self {
            weather_hover_scale: 1.08,
            weather_hover_ms: 150,
            corner_radius_px: 24.0,
            glass_opacity: 1.0,
            magnification_range_px: 210.0,
            icon_gap_multiplier: 1.0,
            media_card_width_px: 228.0,
            media_card_height_px: 48.0,
            media_card_radius_px: 15.0,
            show_separators: true,
            hiding_background: None,
            hiding_opacity: None,
            sync_taskbar_pins: false,
            hide_system_hosts: true,
            weather_position: DockWidgetPosition::DockRight,
            show_clock: true,
            clock_position: DockWidgetPosition::DockRight,
        }
    }
}

impl DockDetailedConfig {
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.weather_hover_scale = finite_or(self.weather_hover_scale, 1.08).clamp(1.0, 1.25);
        self.weather_hover_ms = self.weather_hover_ms.clamp(40, 500);
        self.corner_radius_px = finite_or(self.corner_radius_px, 18.0).clamp(0.0, 36.0);
        self.glass_opacity = finite_or(self.glass_opacity, 1.0).clamp(0.2, 1.5);
        self.magnification_range_px =
            finite_or(self.magnification_range_px, 210.0).clamp(80.0, 420.0);
        self.icon_gap_multiplier = finite_or(self.icon_gap_multiplier, 1.0).clamp(0.5, 2.0);
        // Auto-upgrade legacy uncustomized default dimensions so updates apply cleanly.
        if (self.media_card_width_px - 292.0).abs() < 0.01
            && (self.media_card_height_px - 86.0).abs() < 0.01
            && (self.media_card_radius_px - 18.0).abs() < 0.01
        {
            self.media_card_width_px = 228.0;
            self.media_card_height_px = 48.0;
            self.media_card_radius_px = 15.0;
        }
        self.media_card_width_px = finite_or(self.media_card_width_px, 228.0).clamp(180.0, 360.0);
        self.media_card_height_px = finite_or(self.media_card_height_px, 48.0).clamp(42.0, 96.0);
        self.media_card_radius_px = finite_or(self.media_card_radius_px, 15.0).clamp(8.0, 28.0);
        self.hiding_background = crate::sanitize_hex_color(self.hiding_background);
        self.hiding_opacity = self.hiding_opacity.map(|v| v.min(100));
        self
    }
}

/// Detailed Top Menu Bar configuration (`configs/menubar.json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct MenuBarDetailedConfig {
    pub height_px: f32,
    pub font_size_px: f32,
    pub item_gap_px: f32,
    pub volume_wheel_step_percent: u8,
    pub replace_quick_settings: bool,
    pub clock_opens_notification_center: bool,
    pub accessory_click_opens_widget: bool,
    pub keep_windows_below: bool,
    pub hiding_background: Option<String>,
    pub hiding_opacity: Option<u8>,
    pub right_items: MenuBarRightItemsConfig,
}

impl Default for MenuBarDetailedConfig {
    fn default() -> Self {
        Self {
            height_px: 28.0,
            font_size_px: 12.5,
            item_gap_px: 16.0,
            volume_wheel_step_percent: 4,
            replace_quick_settings: true,
            clock_opens_notification_center: true,
            accessory_click_opens_widget: true,
            keep_windows_below: true,
            hiding_background: None,
            hiding_opacity: None,
            right_items: MenuBarRightItemsConfig::default(),
        }
    }
}

impl MenuBarDetailedConfig {
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.height_px = finite_or(self.height_px, 28.0).clamp(22.0, 44.0);
        self.font_size_px = finite_or(self.font_size_px, 12.5).clamp(10.0, 18.0);
        self.item_gap_px = finite_or(self.item_gap_px, 10.0).clamp(4.0, 24.0);
        self.volume_wheel_step_percent = self.volume_wheel_step_percent.clamp(1, 20);
        self.hiding_background = crate::sanitize_hex_color(self.hiding_background);
        self.hiding_opacity = self.hiding_opacity.map(|v| v.min(100));
        self
    }
}

/// Detailed Notification, Calendar & Focus Center configuration (`configs/calendar.json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct CalendarDetailedConfig {
    pub width_px: f32,
    pub corner_radius_px: f32,
    pub max_notifications: usize,
    pub focus_default_minutes: u32,
    pub focus_step_minutes: u32,
    pub show_notifications: bool,
    pub custom_toasts: bool,
    pub show_calendar: bool,
    pub show_focus: bool,
    pub week_start: WeekStart,
}

impl Default for CalendarDetailedConfig {
    fn default() -> Self {
        Self {
            width_px: 344.0,
            corner_radius_px: 18.0,
            max_notifications: 12,
            focus_default_minutes: 25,
            focus_step_minutes: 5,
            show_notifications: true,
            custom_toasts: true,
            show_calendar: true,
            show_focus: true,
            week_start: WeekStart::Monday,
        }
    }
}

impl CalendarDetailedConfig {
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.width_px = finite_or(self.width_px, 344.0).clamp(280.0, 480.0);
        self.corner_radius_px = finite_or(self.corner_radius_px, 18.0).clamp(8.0, 32.0);
        self.max_notifications = self.max_notifications.clamp(1, 50);
        self.focus_default_minutes = self.focus_default_minutes.clamp(5, 120);
        self.focus_step_minutes = self.focus_step_minutes.clamp(1, 30);
        self
    }
}

/// Detailed Windows Start Launcher configuration (`configs/start.json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct StartDetailedConfig {
    pub enable_pins: bool,
    pub pinned_apps: Option<Vec<String>>,
    pub pinned_scroll: bool,
    pub pinned_max: u32,
    pub panel_width_scale: f32,
    pub panel_max_height_ratio: f32,
    pub corner_radius_px: f32,
    /// `0` follows `startMenuSize`; `4..=10` forces explicit grid columns.
    pub columns: usize,
    pub category_show_all: bool,
    pub category_item_limit: u32,
    pub custom_categories: Vec<CustomStartCategory>,
    pub hidden_categories: Vec<String>,
    pub direct_uninstall: bool,
    pub category_widget_width_px: f32,
    pub category_widget_columns: usize,
    pub show_search: bool,
    pub prioritize_frequent: bool,
    pub show_footer: bool,
    pub context_menu: StartContextMenuConfig,
}

impl Default for StartDetailedConfig {
    fn default() -> Self {
        Self {
            enable_pins: true,
            pinned_apps: None,
            pinned_scroll: true,
            pinned_max: 0,
            panel_width_scale: 1.0,
            panel_max_height_ratio: 0.78,
            corner_radius_px: 22.0,
            columns: 0,
            category_show_all: false,
            category_item_limit: 6,
            custom_categories: Vec::new(),
            hidden_categories: Vec::new(),
            direct_uninstall: false,
            category_widget_width_px: 520.0,
            category_widget_columns: 4,
            show_search: true,
            prioritize_frequent: true,
            show_footer: true,
            context_menu: StartContextMenuConfig::default(),
        }
    }
}

impl StartDetailedConfig {
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.panel_width_scale = finite_or(self.panel_width_scale, 1.0).clamp(0.75, 1.5);
        self.panel_max_height_ratio = finite_or(self.panel_max_height_ratio, 0.78).clamp(0.5, 0.92);
        self.corner_radius_px = finite_or(self.corner_radius_px, 22.0).clamp(8.0, 36.0);
        self.columns = if self.columns == 0 {
            0
        } else {
            self.columns.clamp(4, 10)
        };
        self.category_item_limit = if self.category_item_limit == 0 {
            6
        } else {
            self.category_item_limit.clamp(
                crate::START_MENU_CATEGORY_LIMIT_RANGE.0,
                crate::START_MENU_CATEGORY_LIMIT_RANGE.1,
            )
        };
        self.category_widget_width_px =
            finite_or(self.category_widget_width_px, 520.0).clamp(360.0, 820.0);
        self.category_widget_columns = self.category_widget_columns.clamp(3, 8);
        self.custom_categories = crate::sanitize_custom_categories(self.custom_categories);
        self.hidden_categories = crate::sanitize_hidden_categories(self.hidden_categories);
        self.pinned_max = crate::sanitize_pinned_max(self.pinned_max);
        self
    }
}

/// Detailed Muelle Control Center / Quick Settings configuration (`configs/control_center.json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct ControlCenterDetailedConfig {
    pub enabled: bool,
    pub appearance: Option<Appearance>,
    pub width_px: f32,
    pub corner_radius_px: f32,
    pub show_media_card: bool,
    pub show_volume_slider: bool,
    pub show_sound_output: bool,
    pub show_accessibility: bool,
    pub show_project: bool,
    pub show_wifi: bool,
    pub show_bluetooth: bool,
    pub show_night_light: bool,
    pub show_energy_saver: bool,
    pub show_live_captions: bool,
    pub show_nearby_sharing: bool,
}

impl Default for ControlCenterDetailedConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            appearance: None,
            width_px: 316.0,
            corner_radius_px: 20.0,
            show_media_card: true,
            show_volume_slider: true,
            show_sound_output: true,
            show_accessibility: true,
            show_project: true,
            show_wifi: true,
            show_bluetooth: true,
            show_night_light: true,
            show_energy_saver: true,
            show_live_captions: true,
            show_nearby_sharing: true,
        }
    }
}

impl ControlCenterDetailedConfig {
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.width_px = finite_or(self.width_px, 316.0).clamp(280.0, 480.0);
        self.corner_radius_px = finite_or(self.corner_radius_px, 20.0).clamp(8.0, 32.0);
        self
    }
}

/// Detailed Muelle custom Alt+Tab window switcher configuration (`configs/alt_tab.json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct AltTabDetailedConfig {
    pub custom_enabled: bool,
    pub appearance: Option<Appearance>,
    pub show_thumbnails: bool,
    pub show_app_icons: bool,
    pub show_window_titles: bool,
    pub max_columns: u32,
    pub card_width_px: f32,
    pub card_height_px: f32,
    pub corner_radius_px: f32,
    pub show_close_button: bool,
}

impl Default for AltTabDetailedConfig {
    fn default() -> Self {
        Self {
            custom_enabled: true,
            appearance: None,
            show_thumbnails: true,
            show_app_icons: true,
            show_window_titles: true,
            max_columns: 5,
            card_width_px: 196.0,
            card_height_px: 146.0,
            corner_radius_px: 22.0,
            show_close_button: true,
        }
    }
}

impl AltTabDetailedConfig {
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.max_columns = self.max_columns.clamp(2, 8);
        self.card_width_px = finite_or(self.card_width_px, 196.0).clamp(130.0, 320.0);
        self.card_height_px = finite_or(self.card_height_px, 146.0).clamp(100.0, 260.0);
        self.corner_radius_px = finite_or(self.corner_radius_px, 22.0).clamp(8.0, 36.0);
        self
    }
}

/// Detailed Muelle redesigned `Win+Tab` Task View configuration (`configs/win_tab.json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct WinTabDetailedConfig {
    pub custom_enabled: bool,
    pub appearance: Option<Appearance>,
    pub show_desktops: bool,
    pub show_thumbnails: bool,
    pub show_app_icons: bool,
    pub show_window_titles: bool,
    pub show_search: bool,
    pub max_columns: u32,
    pub card_width_px: f32,
    pub card_height_px: f32,
    pub corner_radius_px: f32,
    pub show_close_button: bool,
}

impl Default for WinTabDetailedConfig {
    fn default() -> Self {
        Self {
            custom_enabled: true,
            appearance: None,
            show_desktops: true,
            show_thumbnails: true,
            show_app_icons: true,
            show_window_titles: true,
            show_search: true,
            max_columns: 4,
            card_width_px: 224.0,
            card_height_px: 164.0,
            corner_radius_px: 24.0,
            show_close_button: true,
        }
    }
}

impl WinTabDetailedConfig {
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.max_columns = self.max_columns.clamp(2, 6);
        self.card_width_px = finite_or(self.card_width_px, 224.0).clamp(150.0, 360.0);
        self.card_height_px = finite_or(self.card_height_px, 164.0).clamp(110.0, 280.0);
        self.corner_radius_px = finite_or(self.corner_radius_px, 24.0).clamp(8.0, 36.0);
        self
    }
}

/// Detailed wireless device battery widget configuration (`configs/accessories.json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct AccessoryWidgetDetailedConfig {
    pub open_widget_on_click: bool,
    pub appearance: Option<Appearance>,
    pub width_px: f32,
    pub corner_radius_px: f32,
    pub show_device_logo: bool,
    pub show_device_name: bool,
    pub show_battery_bar: bool,
    pub show_battery_percent: bool,
    pub low_battery_threshold: u8,
}

impl Default for AccessoryWidgetDetailedConfig {
    fn default() -> Self {
        Self {
            open_widget_on_click: true,
            appearance: None,
            width_px: 280.0,
            corner_radius_px: 18.0,
            show_device_logo: true,
            show_device_name: true,
            show_battery_bar: true,
            show_battery_percent: true,
            low_battery_threshold: 20,
        }
    }
}

impl AccessoryWidgetDetailedConfig {
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.width_px = finite_or(self.width_px, 280.0).clamp(220.0, 440.0);
        self.corner_radius_px = finite_or(self.corner_radius_px, 18.0).clamp(8.0, 32.0);
        self.low_battery_threshold = self.low_battery_threshold.clamp(5, 50);
        self
    }
}

/// Bundle of all 7 per-feature configuration files under `%APPDATA%\Muelle\configs\`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct DetailedConfigs {
    pub dock: DockDetailedConfig,
    pub menubar: MenuBarDetailedConfig,
    pub calendar: CalendarDetailedConfig,
    pub start: StartDetailedConfig,
    pub control_center: ControlCenterDetailedConfig,
    pub alt_tab: AltTabDetailedConfig,
    pub win_tab: WinTabDetailedConfig,
    pub accessories: AccessoryWidgetDetailedConfig,
}

impl DetailedConfigs {
    #[must_use]
    pub fn sanitized(self) -> Self {
        Self {
            dock: self.dock.sanitized(),
            menubar: self.menubar.sanitized(),
            calendar: self.calendar.sanitized(),
            start: self.start.sanitized(),
            control_center: self.control_center.sanitized(),
            alt_tab: self.alt_tab.sanitized(),
            win_tab: self.win_tab.sanitized(),
            accessories: self.accessories.sanitized(),
        }
    }

    /// Ensures `%APPDATA%\Muelle\configs\*.json` exist on disk and loads each file.
    /// Any single malformed JSON file preserves the fallback from `previous` so
    /// manual editing in an editor never crashes or resets other sections.
    pub fn load_or_init_dir(dir: &Path, previous: &Self, config: &Config) -> Self {
        let _ = fs::create_dir_all(dir);
        let mut seeded = previous.clone();
        seeded.sync_from_config(config);

        let dock = load_or_write(
            &dir.join("dock.json"),
            &seeded.dock,
            DockDetailedConfig::sanitized,
        );
        let menubar = load_or_write(
            &dir.join("menubar.json"),
            &seeded.menubar,
            MenuBarDetailedConfig::sanitized,
        );
        let calendar = load_or_write(
            &dir.join("calendar.json"),
            &seeded.calendar,
            CalendarDetailedConfig::sanitized,
        );
        let start = load_or_write(
            &dir.join("start.json"),
            &seeded.start,
            StartDetailedConfig::sanitized,
        );
        let control_center = load_or_write(
            &dir.join("control_center.json"),
            &seeded.control_center,
            ControlCenterDetailedConfig::sanitized,
        );
        let alt_tab = load_or_write(
            &dir.join("alt_tab.json"),
            &seeded.alt_tab,
            AltTabDetailedConfig::sanitized,
        );
        let win_tab = load_or_write(
            &dir.join("win_tab.json"),
            &seeded.win_tab,
            WinTabDetailedConfig::sanitized,
        );
        let accessories = load_or_write(
            &dir.join("accessories.json"),
            &seeded.accessories,
            AccessoryWidgetDetailedConfig::sanitized,
        );

        Self {
            dock,
            menubar,
            calendar,
            start,
            control_center,
            alt_tab,
            win_tab,
            accessories,
        }
    }

    /// Saves all 7 files cleanly under `dir`.
    pub fn save_all_to_dir(&self, dir: &Path) -> Result<(), ConfigError> {
        fs::create_dir_all(dir).map_err(|source| ConfigError::Io {
            path: dir.to_owned(),
            source,
        })?;
        write_pretty(&dir.join("dock.json"), &self.dock)?;
        write_pretty(&dir.join("menubar.json"), &self.menubar)?;
        write_pretty(&dir.join("calendar.json"), &self.calendar)?;
        write_pretty(&dir.join("start.json"), &self.start)?;
        write_pretty(&dir.join("control_center.json"), &self.control_center)?;
        write_pretty(&dir.join("alt_tab.json"), &self.alt_tab)?;
        write_pretty(&dir.join("win_tab.json"), &self.win_tab)?;
        write_pretty(&dir.join("accessories.json"), &self.accessories)?;
        Ok(())
    }

    /// Updates mirrored fields in `DetailedConfigs` from top-level `Config`.
    pub fn sync_from_config(&mut self, config: &Config) {
        self.calendar.show_notifications = config.notification_center_show_notifications;
        self.calendar.custom_toasts = config.notifications_custom_toasts;
        self.calendar.show_calendar = config.notification_center_show_calendar;
        self.calendar.show_focus = config.notification_center_show_focus;
        self.calendar.week_start = config.notification_center_week_start;

        self.dock
            .hiding_background
            .clone_from(&config.dock_hiding_background);
        self.dock.hiding_opacity = config.dock_hiding_opacity;
        self.dock.sync_taskbar_pins = config.dock_sync_taskbar_pins;
        self.dock.hide_system_hosts = config.dock_hide_system_hosts;
        self.dock.weather_position = config.weather_position;
        self.dock.show_clock = config.dock_clock;
        self.dock.clock_position = config.dock_clock_position;

        self.start.enable_pins = config.start_menu_show_pinned;
        self.start.pinned_apps.clone_from(&config.start_menu_pinned);
        self.start.pinned_scroll = config.start_menu_pinned_scroll;
        self.start.pinned_max = config.start_menu_pinned_max;
        self.start.category_show_all = config.start_menu_category_show_all;
        self.start.category_item_limit = config.start_menu_category_limit;
        self.start
            .custom_categories
            .clone_from(&config.start_menu_custom_categories);
        self.start
            .hidden_categories
            .clone_from(&config.start_menu_hidden_categories);
        self.start.direct_uninstall = config.start_menu_direct_uninstall;
        self.start.show_search = config.start_menu_show_search;
        self.start.prioritize_frequent = config.start_menu_prioritize_frequent;
        self.start.show_footer = config.start_menu_show_footer;
        self.start.context_menu = config.start_menu_context_menu;

        self.menubar.replace_quick_settings = config.menu_bar_control_center;
        self.menubar.accessory_click_opens_widget = config.accessory_widget_on_click;
        self.menubar.keep_windows_below = config.menu_bar_keep_windows_below;
        self.menubar
            .hiding_background
            .clone_from(&config.menu_bar_hiding_background);
        self.menubar.hiding_opacity = config.menu_bar_hiding_opacity;
        self.menubar.right_items = config.menu_bar_right_items;

        self.control_center.enabled = config.menu_bar_control_center;
        self.control_center.show_media_card = config.control_center_show_media;
        self.control_center.appearance = config.control_center_appearance;

        self.alt_tab.custom_enabled = config.alt_tab_custom;
        self.alt_tab.show_thumbnails = config.alt_tab_show_thumbnails;
        self.alt_tab.show_window_titles = config.alt_tab_show_titles;
        self.alt_tab.max_columns = config.alt_tab_max_columns;
        self.alt_tab.appearance = config.alt_tab_appearance;

        self.win_tab.custom_enabled = config.win_tab_custom;
        self.win_tab.show_desktops = config.win_tab_show_desktops;
        self.win_tab.show_thumbnails = config.win_tab_show_thumbnails;
        self.win_tab.appearance = config.win_tab_appearance;

        self.accessories.open_widget_on_click = config.accessory_widget_on_click;
        self.accessories.appearance = config.accessory_widget_appearance;
    }

    /// Applies user edits made directly inside `configs/*.json` back onto top-level `Config`,
    /// returning `true` if any top-level `Config` field changed.
    pub fn apply_diff_to_config(&self, previous: &Self, config: &mut Config) -> bool {
        let mut changed = false;

        if self.calendar.show_notifications != previous.calendar.show_notifications {
            config.notification_center_show_notifications = self.calendar.show_notifications;
            changed = true;
        }
        if self.calendar.custom_toasts != previous.calendar.custom_toasts {
            config.notifications_custom_toasts = self.calendar.custom_toasts;
            changed = true;
        }
        if self.calendar.show_calendar != previous.calendar.show_calendar {
            config.notification_center_show_calendar = self.calendar.show_calendar;
            changed = true;
        }
        if self.calendar.show_focus != previous.calendar.show_focus {
            config.notification_center_show_focus = self.calendar.show_focus;
            changed = true;
        }
        if self.calendar.week_start != previous.calendar.week_start {
            config.notification_center_week_start = self.calendar.week_start;
            changed = true;
        }

        if self.dock.hiding_background != previous.dock.hiding_background {
            config
                .dock_hiding_background
                .clone_from(&self.dock.hiding_background);
            changed = true;
        }
        if self.dock.hiding_opacity != previous.dock.hiding_opacity {
            config.dock_hiding_opacity = self.dock.hiding_opacity;
            changed = true;
        }
        if self.dock.sync_taskbar_pins != previous.dock.sync_taskbar_pins {
            config.dock_sync_taskbar_pins = self.dock.sync_taskbar_pins;
            changed = true;
        }
        if self.dock.hide_system_hosts != previous.dock.hide_system_hosts {
            config.dock_hide_system_hosts = self.dock.hide_system_hosts;
            changed = true;
        }
        if self.dock.weather_position != previous.dock.weather_position {
            config.weather_position = self.dock.weather_position;
            changed = true;
        }
        if self.dock.show_clock != previous.dock.show_clock {
            config.dock_clock = self.dock.show_clock;
            changed = true;
        }
        if self.dock.clock_position != previous.dock.clock_position {
            config.dock_clock_position = self.dock.clock_position;
            changed = true;
        }
        if self.menubar.keep_windows_below != previous.menubar.keep_windows_below {
            config.menu_bar_keep_windows_below = self.menubar.keep_windows_below;
            changed = true;
        }
        if self.menubar.hiding_background != previous.menubar.hiding_background {
            config
                .menu_bar_hiding_background
                .clone_from(&self.menubar.hiding_background);
            changed = true;
        }
        if self.menubar.hiding_opacity != previous.menubar.hiding_opacity {
            config.menu_bar_hiding_opacity = self.menubar.hiding_opacity;
            changed = true;
        }
        if self.menubar.right_items != previous.menubar.right_items {
            config.menu_bar_right_items = self.menubar.right_items;
            changed = true;
        }

        if self.start.enable_pins != previous.start.enable_pins {
            config.start_menu_show_pinned = self.start.enable_pins;
            changed = true;
        }
        if self.start.pinned_apps != previous.start.pinned_apps {
            config.start_menu_pinned.clone_from(&self.start.pinned_apps);
            changed = true;
        }
        if self.start.pinned_scroll != previous.start.pinned_scroll {
            config.start_menu_pinned_scroll = self.start.pinned_scroll;
            changed = true;
        }
        if self.start.pinned_max != previous.start.pinned_max {
            config.start_menu_pinned_max = self.start.pinned_max;
            changed = true;
        }
        if self.start.category_show_all != previous.start.category_show_all {
            config.start_menu_category_show_all = self.start.category_show_all;
            changed = true;
        }
        if self.start.category_item_limit != previous.start.category_item_limit {
            config.start_menu_category_limit = self.start.category_item_limit;
            changed = true;
        }
        if self.start.custom_categories != previous.start.custom_categories {
            config
                .start_menu_custom_categories
                .clone_from(&self.start.custom_categories);
            changed = true;
        }
        if self.start.hidden_categories != previous.start.hidden_categories {
            config
                .start_menu_hidden_categories
                .clone_from(&self.start.hidden_categories);
            changed = true;
        }
        if self.start.direct_uninstall != previous.start.direct_uninstall {
            config.start_menu_direct_uninstall = self.start.direct_uninstall;
            changed = true;
        }
        if self.start.show_search != previous.start.show_search {
            config.start_menu_show_search = self.start.show_search;
            changed = true;
        }
        if self.start.prioritize_frequent != previous.start.prioritize_frequent {
            config.start_menu_prioritize_frequent = self.start.prioritize_frequent;
            changed = true;
        }
        if self.start.show_footer != previous.start.show_footer {
            config.start_menu_show_footer = self.start.show_footer;
            changed = true;
        }
        if self.start.context_menu != previous.start.context_menu {
            config.start_menu_context_menu = self.start.context_menu;
            changed = true;
        }

        if self.control_center.enabled != previous.control_center.enabled {
            config.menu_bar_control_center = self.control_center.enabled;
            changed = true;
        } else if self.menubar.replace_quick_settings != previous.menubar.replace_quick_settings {
            config.menu_bar_control_center = self.menubar.replace_quick_settings;
            changed = true;
        }
        if self.control_center.show_media_card != previous.control_center.show_media_card {
            config.control_center_show_media = self.control_center.show_media_card;
            changed = true;
        }
        if self.control_center.appearance != previous.control_center.appearance {
            config.control_center_appearance = self.control_center.appearance;
            changed = true;
        }

        if self.alt_tab.custom_enabled != previous.alt_tab.custom_enabled {
            config.alt_tab_custom = self.alt_tab.custom_enabled;
            changed = true;
        }
        if self.alt_tab.show_thumbnails != previous.alt_tab.show_thumbnails {
            config.alt_tab_show_thumbnails = self.alt_tab.show_thumbnails;
            changed = true;
        }
        if self.alt_tab.show_window_titles != previous.alt_tab.show_window_titles {
            config.alt_tab_show_titles = self.alt_tab.show_window_titles;
            changed = true;
        }
        if self.alt_tab.max_columns != previous.alt_tab.max_columns {
            config.alt_tab_max_columns = self.alt_tab.max_columns;
            changed = true;
        }
        if self.alt_tab.appearance != previous.alt_tab.appearance {
            config.alt_tab_appearance = self.alt_tab.appearance;
            changed = true;
        }

        if self.win_tab.custom_enabled != previous.win_tab.custom_enabled {
            config.win_tab_custom = self.win_tab.custom_enabled;
            changed = true;
        }
        if self.win_tab.show_desktops != previous.win_tab.show_desktops {
            config.win_tab_show_desktops = self.win_tab.show_desktops;
            changed = true;
        }
        if self.win_tab.show_thumbnails != previous.win_tab.show_thumbnails {
            config.win_tab_show_thumbnails = self.win_tab.show_thumbnails;
            changed = true;
        }
        if self.win_tab.appearance != previous.win_tab.appearance {
            config.win_tab_appearance = self.win_tab.appearance;
            changed = true;
        }

        if self.accessories.open_widget_on_click != previous.accessories.open_widget_on_click {
            config.accessory_widget_on_click = self.accessories.open_widget_on_click;
            changed = true;
        } else if self.menubar.accessory_click_opens_widget
            != previous.menubar.accessory_click_opens_widget
        {
            config.accessory_widget_on_click = self.menubar.accessory_click_opens_widget;
            changed = true;
        }
        if self.accessories.appearance != previous.accessories.appearance {
            config.accessory_widget_appearance = self.accessories.appearance;
            changed = true;
        }

        changed
    }
}

/// Default `%APPDATA%\Muelle\configs` directory path.
#[must_use]
pub fn default_configs_dir() -> PathBuf {
    crate::default_path().with_file_name("configs")
}

/// Writes one named section file cleanly (`"dock"`, `"menubar"`, `"calendar"`, `"start"`,
/// `"control_center"`, `"alt_tab"`, `"accessories"`).
pub fn save_section(
    dir: &Path,
    section: &str,
    configs: &DetailedConfigs,
) -> Result<(), ConfigError> {
    fs::create_dir_all(dir).map_err(|source| ConfigError::Io {
        path: dir.to_owned(),
        source,
    })?;
    match section {
        "dock" => write_pretty(&dir.join("dock.json"), &configs.dock),
        "menubar" => write_pretty(&dir.join("menubar.json"), &configs.menubar),
        "calendar" => write_pretty(&dir.join("calendar.json"), &configs.calendar),
        "start" => write_pretty(&dir.join("start.json"), &configs.start),
        "control_center" => write_pretty(&dir.join("control_center.json"), &configs.control_center),
        "alt_tab" => write_pretty(&dir.join("alt_tab.json"), &configs.alt_tab),
        "win_tab" => write_pretty(&dir.join("win_tab.json"), &configs.win_tab),
        "accessories" => write_pretty(&dir.join("accessories.json"), &configs.accessories),
        _ => Ok(()),
    }
}

fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

fn load_or_write<T>(path: &Path, fallback: &T, sanitize: fn(T) -> T) -> T
where
    T: Serialize + DeserializeOwned + Clone,
{
    match fs::read_to_string(path) {
        Ok(raw) => {
            let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
            serde_json::from_str::<T>(trimmed).map_or_else(|_| fallback.clone(), sanitize)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let clean = sanitize(fallback.clone());
            let _ = write_pretty(path, &clean);
            clean
        }
        Err(_) => fallback.clone(),
    }
}

fn write_pretty<T: Serialize>(path: &Path, value: &T) -> Result<(), ConfigError> {
    let io_error = |source| ConfigError::Io {
        path: path.to_owned(),
        source,
    };
    let text = serde_json::to_string_pretty(value)?;
    let tmp = path.with_extension("json.tmp");
    let mut file = File::create(&tmp).map_err(io_error)?;
    file.write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(io_error)?;
    drop(file);
    let start = Instant::now();
    loop {
        match fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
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
