import { Channel, invoke } from "@tauri-apps/api/core";

export type Language =
  | "auto"
  | "es"
  | "en"
  | "fr"
  | "zh"
  | "hi"
  | "ar"
  | "bn"
  | "pt"
  | "ru"
  | "tr";
export type IslandStyle = "notch" | "bubble";
export type GenieSpeed = "normal" | "fast" | "faster";
export type MascotCharacter =
  | "crab"
  | "cat"
  | "fox"
  | "capybara"
  | "mochi"
  | "girl"
  | "santa";
export type DockPosition = "left" | "bottom" | "right";
export type DockWidgetPosition = "farLeft" | "dockLeft" | "dockRight" | "farRight";
export type DockDensity = "compact" | "normal" | "spacious";
export type DockAutoHideSpeed = "smooth" | "normal" | "fast";
/** View of the existing two settings; saved atomically as a mutually exclusive pair. */
export type DockHidingMode = "visible" | "automatic" | "intelligent";
export type WeekStart = "monday" | "sunday";
export type StartMenuLayout = "grid" | "categories";
export type StartMenuSize = "compact" | "normal" | "large";
export interface CustomStartCategory {
  id: string;
  name: string;
  apps: string[];
}
export interface StartContextMenuConfig {
  open: boolean;
  runAsAdmin: boolean;
  pinToStart: boolean;
  pinToDock: boolean;
  createDesktopShortcut: boolean;
  uninstall: boolean;
}
export interface MenuBarRightItemsConfig {
  clock: boolean;
  controlCenter: boolean;
  privacy: boolean;
  search: boolean;
  bluetooth: boolean;
  network: boolean;
  sound: boolean;
  battery: boolean;
  accessories: boolean;
  inputLanguage: boolean;
  trayIcons: boolean;
  hiddenIcons: boolean;
  taskView: boolean;
  widgets: boolean;
}
export type DetailedConfigSection =
  | "dock"
  | "menubar"
  | "calendar"
  | "start"
  | "control_center"
  | "alt_tab"
  | "win_tab"
  | "accessories";
export interface DockDetailedConfig {
  weatherHoverScale: number;
  weatherHoverMs: number;
  cornerRadiusPx: number;
  glassOpacity: number;
  magnificationRangePx: number;
  iconGapMultiplier: number;
  mediaCardWidthPx: number;
  mediaCardHeightPx: number;
  mediaCardRadiusPx: number;
  showSeparators: boolean;
  hidingBackground: string | null;
  hidingOpacity: number | null;
  syncTaskbarPins: boolean;
  hideSystemHosts: boolean;
  weatherPosition: DockWidgetPosition;
  showClock: boolean;
  clockPosition: DockWidgetPosition;
  rightItems: MenuBarRightItemsConfig;
}
export interface MenuBarDetailedConfig {
  heightPx: number;
  fontSizePx: number;
  itemGapPx: number;
  volumeWheelStepPercent: number;
  replaceQuickSettings: boolean;
  clockOpensNotificationCenter: boolean;
  accessoryClickOpensWidget: boolean;
  keepWindowsBelow: boolean;
  hidingBackground: string | null;
  hidingOpacity: number | null;
  rightItems: MenuBarRightItemsConfig;
}
export interface CalendarDetailedConfig {
  widthPx: number;
  cornerRadiusPx: number;
  maxNotifications: number;
  focusDefaultMinutes: number;
  focusStepMinutes: number;
  showNotifications: boolean;
  customToasts: boolean;
  showCalendar: boolean;
  showFocus: boolean;
  weekStart: WeekStart;
}
export interface StartDetailedConfig {
  enablePins: boolean;
  pinnedApps: string[] | null;
  pinnedScroll: boolean;
  pinnedMax: number;
  panelWidthScale: number;
  panelMaxHeightRatio: number;
  cornerRadiusPx: number;
  columns: number;
  categoryShowAll: boolean;
  categoryItemLimit: number;
  customCategories: CustomStartCategory[];
  hiddenCategories: string[];
  directUninstall: boolean;
  categoryWidgetWidthPx: number;
  categoryWidgetColumns: number;
  showSearch: boolean;
  showFooter: boolean;
  prioritizeFrequent: boolean;
  contextMenu: StartContextMenuConfig;
}
export interface ControlCenterDetailedConfig {
  enabled: boolean;
  appearance: Appearance | null;
  widthPx: number;
  cornerRadiusPx: number;
  showMediaCard: boolean;
  showVolumeSlider: boolean;
  showSoundOutput: boolean;
  showAccessibility: boolean;
  showProject: boolean;
  showWifi: boolean;
  showBluetooth: boolean;
  showNightLight: boolean;
  showEnergySaver: boolean;
  showLiveCaptions: boolean;
  showNearbySharing: boolean;
}
export interface AltTabDetailedConfig {
  customEnabled: boolean;
  appearance: Appearance | null;
  showThumbnails: boolean;
  showAppIcons: boolean;
  showWindowTitles: boolean;
  maxColumns: number;
  cardWidthPx: number;
  cardHeightPx: number;
  cornerRadiusPx: number;
  showCloseButton: boolean;
}
export interface WinTabDetailedConfig {
  customEnabled: boolean;
  appearance: Appearance | null;
  showDesktops: boolean;
  showThumbnails: boolean;
  showAppIcons: boolean;
  showWindowTitles: boolean;
  showSearch: boolean;
  maxColumns: number;
  cardWidthPx: number;
  cardHeightPx: number;
  cornerRadiusPx: number;
  showCloseButton: boolean;
}
export interface AccessoryWidgetDetailedConfig {
  openWidgetOnClick: boolean;
  appearance: Appearance | null;
  widthPx: number;
  cornerRadiusPx: number;
  showDeviceLogo: boolean;
  showDeviceName: boolean;
  showBatteryBar: boolean;
  showBatteryPercent: boolean;
  lowBatteryThreshold: number;
}
export interface DetailedConfigs {
  dock: DockDetailedConfig;
  menubar: MenuBarDetailedConfig;
  calendar: CalendarDetailedConfig;
  start: StartDetailedConfig;
  controlCenter: ControlCenterDetailedConfig;
  altTab: AltTabDetailedConfig;
  winTab: WinTabDetailedConfig;
  accessories: AccessoryWidgetDetailedConfig;
}
export interface InstalledApp {
  id: string;
  name: string;
}
/** `auto` follows Windows' light or dark mode. */
export type Appearance =
  | "auto"
  | "light"
  | "dark"
  | "frosted"
  | "clear"
  | "liquidGlass";
export interface WeatherLocation {
  latitudeE2: number;
  longitudeE2: number;
  updatedAt: number;
}
export interface LocatedWeather extends WeatherLocation {
  city?: WeatherCity | null;
}
export type WeatherLocationMode = "auto" | "city";
export type WeatherTemperatureUnit = "celsius" | "fahrenheit";
export interface WeatherCity { label: string; latitudeE2: number; longitudeE2: number; timezone?: string | null }

/** Mirrors `muelle_config::Config`. */
export interface Config {
  version: number;
  pinned: string[];
  recent: string[];
  autoHide: boolean;
  smartHide: boolean;
  iconSize: number;
  magnification: boolean;
  magnifiedSize: number;
  dockPosition: DockPosition;
  dockMonitor: string | null;
  dockEdgeGap: number;
  dockDensity: DockDensity;
  dockAutoHideSpeed: DockAutoHideSpeed;
  showStart: boolean;
  showTrash: boolean;
  showDownloads: boolean;
  pinExplorer: boolean;
  genie: boolean;
  genieSpeed: GenieSpeed;
  showMinimized: boolean;
  showOtherWorkspaces: boolean;
  jumpLists: boolean;
  /** Floating playback pill below dock hover previews for active media apps. */
  dockMediaControls?: boolean;
  dockHidingBackground?: string | null;
  dockHidingOpacity?: number | null;
  dockSyncTaskbarPins?: boolean;
  dockHideSystemHosts?: boolean;
  menuBarKeepWindowsBelow?: boolean;
  menuBarHidingBackground?: string | null;
  menuBarHidingOpacity?: number | null;
  menuBarRightItems?: MenuBarRightItemsConfig;
  menuBar: boolean;
  menuBarAutoHide: boolean;
  menuBarSmartHide?: boolean;
  aiUsage: boolean;
  menuBarMusic: boolean;
  menuBarIslandStyle: IslandStyle;
  /** Expand the music or AI usage island automatically on pointer hover. */
  menuBarIslandHoverExpand?: boolean;
  /** A bell at the right end of the menu bar that opens the notification center. */
  menuBarNotifications: boolean;
  /** Muelle's redesigned Notification, Calendar & Focus Center flyout. */
  menuBarNotificationCenter?: boolean;
  notificationsCustomToasts?: boolean;
  notificationCenterShowNotifications?: boolean;
  notificationCenterShowCalendar?: boolean;
  notificationCenterShowFocus?: boolean;
  notificationCenterWeekStart?: WeekStart;
  notificationCenterAppearance?: Appearance | null;
  /** Muelle's redesigned Start launcher and its layout/appearance options. */
  startMenuCustom?: boolean;
  startMenuLayout?: StartMenuLayout;
  startMenuSize?: StartMenuSize;
  startMenuShowSearch?: boolean;
  startMenuPrioritizeFrequent?: boolean;
  startMenuShowPinned?: boolean;
  startMenuPinnedScroll?: boolean;
  startMenuPinnedMax?: number;
  startMenuPinned?: string[] | null;
  startMenuContextMenu?: StartContextMenuConfig;
  startMenuShowFooter?: boolean;
  startMenuCategoryShowAll?: boolean;
  startMenuCategoryLimit?: number;
  startMenuCustomCategories?: CustomStartCategory[];
  startMenuHiddenCategories?: string[];
  startMenuDirectUninstall?: boolean;
  startMenuAppearance?: Appearance | null;
  menuBarControlCenter?: boolean;
  controlCenterShowMedia?: boolean;
  controlCenterAppearance?: Appearance | null;
  altTabCustom?: boolean;
  altTabShowThumbnails?: boolean;
  altTabShowTitles?: boolean;
  altTabMaxColumns?: number;
  altTabAppearance?: Appearance | null;
  winTabCustom?: boolean;
  winTabShowDesktops?: boolean;
  winTabShowThumbnails?: boolean;
  winTabAppearance?: Appearance | null;
  accessoryWidgetOnClick?: boolean;
  accessoryWidgetAppearance?: Appearance | null;
  /** What the clock opens (an app, shortcut or URI); null for the notification center. */
  menuBarClockTarget: string | null;
  accessoryBattery: boolean;
  weather?: boolean;
  weatherPosition?: DockWidgetPosition;
  dockClock?: boolean;
  dockClockPosition?: DockWidgetPosition;
  weatherTemperatureUnit?: WeatherTemperatureUnit;
  weatherLocation?: WeatherLocation | null;
  weatherAutoCity?: WeatherCity | null;
  weatherLocationMode?: WeatherLocationMode;
  weatherCity?: WeatherCity | null;
  menuBarSystemMonitor?: boolean;
  /** The menu bar on every display, not only the primary one. */
  menuBarAllDisplays?: boolean;
  showIndicators: boolean;
  showRecents: boolean;
  bounceOnOpen: boolean;
  mascot: boolean;
  mascotCharacter?: MascotCharacter;
  mascotAlwaysVisible?: boolean;
  mascotBreakReminder?: boolean;
  checkUpdates: boolean;
  autoUpdate: boolean;
  language: Language;
  appearance: Appearance;
  /** The menu bar's own theme; null (or missing) gives it the dock's. */
  menuBarAppearance: Appearance | null;
  /** The folder shown at the right of the dock, whose contents open as a menu. */
  shortcutsFolder: string | null;
}

export const ICON_SIZE = { min: 24, max: 96 } as const;
export const DOCK_EDGE_GAP = { min: 0, max: 32 } as const;
export const START_CATEGORY_LIMIT = { min: 3, max: 24 } as const;
export const START_PINNED_MAX = { min: 0, max: 42 } as const;
export const ALT_TAB_COLUMNS = { min: 2, max: 8 } as const;
export const MAX_MAGNIFIED_SIZE = 160;

export const loadConfig = () => invoke<Config>("get_config");
export const loadInstalledApps = () => invoke<InstalledApp[]>("installed_apps");
/** A `.catch` handler for failures the window recovers from on its own:
 * nothing is shown, but the error is written to muelle.log. */
export const logError = (context: string) => (error: unknown) => {
  void invoke<void>("log_frontend_error", { context, message: String(error) }).catch(() => { });
};
export const takeSettingsTarget = () =>
  invoke<"weather" | null>("settings_target");
export const defaultConfig = () => invoke<Config>("default_config");
export const saveConfig = (patch: Partial<Config>, previewMascot = false) =>
  invoke<Config>("set_config", { patch, previewMascot });
export const loadDetailedConfigs = () =>
  invoke<DetailedConfigs>("get_detailed_configs");
export const saveDetailedSection = (
  section: DetailedConfigSection,
  payload: Record<string, unknown>,
) => invoke<DetailedConfigs>("save_detailed_section", { section, payload });
export const openConfigsFolder = () => invoke<void>("open_configs_folder");
export const getAutostart = () => invoke<boolean>("get_autostart");
/** Current Windows values for display only; never merge these into Config. */
export interface WindowsPreferences {
  animations: boolean;
  displays: {
    id: string;
    name: string;
    width: number;
    height: number;
    primary: boolean;
  }[];
}

let windowsPreferencesRequest: Promise<WindowsPreferences> | undefined;
/** Coalesce overlapping focus/StrictMode reads, but reread after returning from Windows Settings. */
export const loadWindowsPreferences = () =>
  windowsPreferencesRequest ??= invoke<WindowsPreferences>(
    "windows_preferences",
  )
    .finally(() => {
      windowsPreferencesRequest = undefined;
    });
export const openAnimationSettings = () =>
  invoke<void>("open_animation_settings");
export const setAutostart = (enabled: boolean) =>
  invoke<void>("set_autostart", { enabled });
/** The folder the user picks, or null if they cancel. */
export const pickFolder = (current: string | null) =>
  invoke<string | null>("pick_folder", { current });
/** An app or shortcut for the clock to open, or null if the user cancels. */
export const pickClockTarget = (
  current: string | null,
  apps: string,
  all: string,
) => invoke<string | null>("pick_clock_target", { current, apps, all });
export interface UpdateInfo {
  version: string;
  /** Release page with the notes, if the manifest has one. */
  notes: string | null;
}

/** Resolves to the newer version available, or null when up to date. */
export const checkUpdate = () => invoke<UpdateInfo | null>("check_update");
export const openReleaseNotes = (url: string) =>
  invoke<void>("open_release_notes", { url });
/** Fixed project URL, opened only when the user asks. */
export const openRepository = () => invoke<void>("open_repository");
export const locateWeather = (language: string) =>
  invoke<LocatedWeather>("locate_weather", { language });
export const searchWeatherCities = (query: string, language: string) =>
  invoke<WeatherCity[]>("search_weather_cities", { query, language });
export const cancelWeatherLocation = () =>
  invoke<void>("cancel_weather_location");
export const openWeatherLocationSettings = () =>
  invoke<void>("open_weather_location_settings");
export const openWeatherAttribution = () =>
  invoke<void>("open_weather_attribution");
let wallpaperRequest: Promise<string | null> | undefined;
/** Share overlapping reads, but let a later focus retry a missing/changed image. */
export const loadWallpaperPreview = () => {
  if (!wallpaperRequest) {
    const request = invoke<string | null>("wallpaper_preview").catch(() => null)
      .finally(() => {
        if (wallpaperRequest === request) wallpaperRequest = undefined;
      });
    wallpaperRequest = request;
  }
  return wallpaperRequest;
};
let wallpaperSelectionRequest: Promise<number | null> | undefined;
/** Share overlapping reads from StrictMode or quick section navigation. */
export const loadWallpaperSelection = () => {
  if (wallpaperSelectionRequest) return wallpaperSelectionRequest;
  const request = invoke<number | null>("wallpaper_selection").finally(() => {
    if (wallpaperSelectionRequest === request) {
      wallpaperSelectionRequest = undefined;
    }
  });
  wallpaperSelectionRequest = request;
  return request;
};
export const applyWallpaper = async (id: number) => {
  await invoke<void>("apply_wallpaper", { id });
  wallpaperRequest = undefined;
  wallpaperSelectionRequest = undefined;
};

export interface WallpaperSlideshow { enabled: boolean; intervalMinutes: number }
export interface WallpaperProgress { completed: number; total: number }
export const loadWallpaperSlideshow = () => invoke<WallpaperSlideshow>("wallpaper_slideshow");
export const setWallpaperSlideshow = async (enabled: boolean, intervalMinutes: number, onProgress?: (progress: WallpaperProgress) => void) => {
  const progress = new Channel<WallpaperProgress>();
  if (onProgress) progress.onmessage = onProgress;
  const state = await invoke<WallpaperSlideshow>("set_wallpaper_slideshow", { enabled, intervalMinutes, progress });
  wallpaperRequest = undefined;
  wallpaperSelectionRequest = undefined;
  return state;
};
export const installUpdate = () => invoke<void>("install_update");
