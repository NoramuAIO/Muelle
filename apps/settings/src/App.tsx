import { getVersion } from "@tauri-apps/api/app";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  type Appearance,
  type Config,
  type CustomStartCategory,
  type DetailedConfigSection,
  type DetailedConfigs,
  type DockPosition,
  type DockDensity,
  type DockAutoHideSpeed,
  type DockHidingMode,
  type DockWidgetPosition,
  type GenieSpeed,
  type InstalledApp,
  type MascotCharacter,
  type IslandStyle,
  type Language,
  type MenuBarRightItemsConfig,
  type StartContextMenuConfig,
  type StartMenuLayout,
  type StartMenuSize,
  type WeekStart,
  type UpdateInfo,
  type WindowsPreferences,
  ALT_TAB_COLUMNS,
  ICON_SIZE,
  DOCK_EDGE_GAP,
  START_CATEGORY_LIMIT,
  START_PINNED_MAX,
  MAX_MAGNIFIED_SIZE,
  checkUpdate,
  defaultConfig,
  getAutostart,
  openAnimationSettings,
  openConfigsFolder,
  loadWindowsPreferences,
  installUpdate,
  loadConfig,
  loadDetailedConfigs,
  loadInstalledApps,
  loadWallpaperPreview,
  logError,
  takeSettingsTarget,
  openReleaseNotes,
  openRepository,
  pickClockTarget,
  pickFolder,
  saveConfig,
  saveDetailedSection,
  setAutostart,
} from "./config";
import { Card, FeatureTile, FeatureTiles, Row, Segmented, Select, Slider, SubRow, Toggle, VisualChoices } from "./controls";
import {
  AccessoriesTilePreview, DisplaysTilePreview, DockDensityPreview, DockItemPreview, DockPreview, HidingPreview,
  IslandPreview, MascotPreview, MonitorTilePreview, MusicTilePreview, NotificationsTilePreview, SettingIcon,
  SpeedPreview, ThemePreview, UsageTilePreview,
} from "./visuals";
import { type SectionId, SectionIcon } from "./icons";
import { UpdateBanner } from "./UpdateBanner";
import { WallpaperGallery } from "./WallpaperGallery";
import { WeatherSettings } from "./WeatherSettings";
import { type Texts, LANGUAGE_OPTIONS, resolveLanguage, textsFor } from "./i18n";

type UpdateState =
  | { kind: "off" }
  | { kind: "checking" }
  | { kind: "current" }
  | { kind: "available"; info: UpdateInfo }
  | { kind: "installing"; info: UpdateInfo; progress: number | null }
  | { kind: "installFailed"; info: UpdateInfo }
  | { kind: "error" };

const toUpdateState = (found: UpdateInfo | null): UpdateState =>
  found ? { kind: "available", info: found } : { kind: "current" };

/** An update is waiting for the user: the banner and the badge show. */
const pendingUpdate = (state: UpdateState): UpdateInfo | null =>
  state.kind === "available" || state.kind === "installing" || state.kind === "installFailed"
    ? state.info
    : null;

interface ProgressEvent {
  downloaded: number;
  total: number | null;
}

const DETAILED_SECTION_TO_KEY: Record<DetailedConfigSection, keyof DetailedConfigs> = {
  dock: "dock",
  menubar: "menubar",
  calendar: "calendar",
  start: "start",
  control_center: "controlCenter",
  alt_tab: "altTab",
  win_tab: "winTab",
  accessories: "accessories",
};

const DEFAULT_START_CONTEXT_MENU: StartContextMenuConfig = {
  open: true,
  runAsAdmin: true,
  pinToStart: true,
  pinToDock: true,
  createDesktopShortcut: true,
  uninstall: true,
};

const DEFAULT_MENUBAR_RIGHT_ITEMS: MenuBarRightItemsConfig = {
  clock: true,
  controlCenter: true,
  privacy: true,
  search: true,
  bluetooth: true,
  network: true,
  sound: true,
  battery: true,
  accessories: true,
  inputLanguage: true,
  trayIcons: true,
  hiddenIcons: true,
  taskView: true,
  widgets: true,
};

function renderHidingColorControl({
  label,
  value,
  resetLabel,
  onChange,
}: {
  label: string;
  value: string | null | undefined;
  resetLabel: string;
  onChange: (hex: string | null) => void;
}) {
  const color = value ?? "#1c1e24";
  return (
    <div className="color-control">
      <input
        type="color"
        className="color-swatch"
        aria-label={label}
        value={color}
        onChange={(event) => onChange(event.target.value)}
      />
      <span className="color-hex">{value ? value.toUpperCase() : resetLabel}</span>
      {value ? (
        <button type="button" className="push" onClick={() => onChange(null)}>
          {resetLabel}
        </button>
      ) : null}
    </div>
  );
}

/** Coalesce input without postponing the preview until a slider stops moving. */
const SAVE_INTERVAL_MS = 32;
/** How long the reset button stays armed after the first click. */
const RESET_CONFIRM_MS = 4000;

export function App() {
  const [config, setConfig] = useState<Config | null>(null);
  const [autostart, setAutostartState] = useState(false);
  const [windowsPreferences, setWindowsPreferences] = useState<WindowsPreferences | null>(null);
  // Keep the animation notice from flashing while the initial system read is pending.
  const animations = windowsPreferences?.animations ?? true;
  const [section, setSection] = useState<SectionId>("dock");
  const [weatherTarget, setWeatherTarget] = useState(0);
  const [failed, setFailed] = useState<string | null>(null);
  const [version, setVersion] = useState("");
  const [updateState, setUpdateState] = useState<UpdateState>({ kind: "checking" });
  const [confirmingReset, setConfirmingReset] = useState(false);
  const [projectError, setProjectError] = useState(false);
  const [wallpaper, setWallpaper] = useState<string | null>(null);
  const wallpaperRevision = useRef(0);
  const [installedApps, setInstalledApps] = useState<InstalledApp[] | null>(null);
  const [newCategoryName, setNewCategoryName] = useState("");
  const [editingCategoryId, setEditingCategoryId] = useState<string | null>(null);
  const [categoryAppQuery, setCategoryAppQuery] = useState("");
  const [detailed, setDetailed] = useState<DetailedConfigs | null>(null);
  const [activeConfigTab, setActiveConfigTab] = useState<DetailedConfigSection | null>(null);
  const [jsonDraft, setJsonDraft] = useState<string | null>(null);
  const [jsonError, setJsonError] = useState(false);
  /** "Later" hides the banner until Settings is opened again. */
  const [bannerDismissed, setBannerDismissed] = useState(false);
  const pending = useRef<Partial<Config> | null>(null);
  const pendingMascotPreview = useRef(false);
  const writes = useRef(Promise.resolve(true));
  const timer = useRef<number | undefined>(undefined);
  const pendingDetailed = useRef<{ section: DetailedConfigSection; payload: Record<string, unknown> } | null>(null);
  const detailedWrites = useRef(Promise.resolve(true));
  const detailedTimer = useRef<number | undefined>(undefined);
  const detailedRef = useRef<DetailedConfigs | null>(null);
  detailedRef.current = detailed;
  const resetTimer = useRef<number | undefined>(undefined);

  const flushDetailed = useCallback(() => {
    window.clearTimeout(detailedTimer.current);
    detailedTimer.current = undefined;
    if (pendingDetailed.current) {
      detailedWrites.current = detailedWrites.current.then(async () => {
        const latest = pendingDetailed.current;
        if (!latest) return true;
        pendingDetailed.current = null;
        try {
          const saved = await saveDetailedSection(latest.section, latest.payload);
          setDetailed(saved);
          detailedRef.current = saved;
          setFailed(null);
          return true;
        } catch (error) {
          setFailed(String(error));
          return false;
        }
      });
    }
    return detailedWrites.current;
  }, []);

  const flushSettings = useCallback(() => {
    window.clearTimeout(timer.current);
    timer.current = undefined;
    if (pending.current) {
      writes.current = writes.current.then(async () => {
        // Take the patch when its turn starts. A failed earlier write can then
        // rejoin the queue without overwriting a newer choice for the same key.
        const latest = pending.current;
        if (!latest) return true;
        pending.current = null;
        const previewMascot = pendingMascotPreview.current;
        pendingMascotPreview.current = false;
        try {
          await saveConfig(latest, previewMascot);
          if (!pendingDetailed.current) {
            void loadDetailedConfigs()
              .then((synced) => {
                if (!pendingDetailed.current) {
                  setDetailed(synced);
                  detailedRef.current = synced;
                }
              })
              .catch(() => {});
          }
          setFailed(null);
          return true;
        } catch (error) {
          const newerMascotChoice = pending.current && "mascotCharacter" in pending.current;
          pending.current = Object.assign({}, latest, pending.current);
          if (!newerMascotChoice) pendingMascotPreview.current ||= previewMascot;
          setFailed(String(error));
          return false;
        }
      });
    }
    return writes.current;
  }, []);

  useEffect(() => {
    let alive = true;
    let focusRead = 0;
    const readWindowsPreferences = () => {
      loadWindowsPreferences()
        .then((values) => { if (alive) setWindowsPreferences(values); })
        .catch(logError("Windows preferences"));
    };
    const refreshOnFocus = async () => {
      const read = ++focusRead;
      readWindowsPreferences();
      const queued = flushSettings();
      if (!await queued || !alive || pending.current || writes.current !== queued) return;
      const [loaded, loadedDetailed] = await Promise.all([loadConfig(), loadDetailedConfigs()]);
      // A dock menu may have hidden an item. Never replace a newer local edit
      // or a newer focus read with an older snapshot from the native bridge.
      if (alive && read === focusRead && !pending.current && writes.current === queued) {
        setConfig(loaded);
      }
      if (alive && read === focusRead && !pendingDetailed.current) {
        setDetailed(loadedDetailed);
        detailedRef.current = loadedDetailed;
      }
    };
    const refreshWallpaper = () => {
      const read = ++wallpaperRevision.current;
      loadWallpaperPreview().then((image) => {
        if (alive && read === wallpaperRevision.current) setWallpaper(image);
      });
    };
    const onFocus = () => { refreshWallpaper(); readTarget(); void refreshOnFocus().catch(logError("refresh on focus")); };
    readWindowsPreferences();
    refreshWallpaper();
    window.addEventListener("focus", onFocus);
    Promise.all([loadConfig(), getAutostart(), loadDetailedConfigs()])
      .then(([loaded, starts, loadedDetailed]) => {
        if (!alive) return;
        setConfig(loaded);
        setAutostartState(starts);
        setDetailed(loadedDetailed);
        detailedRef.current = loadedDetailed;
        // The only network access in Muelle, and the user can turn it off.
        if (!loaded.checkUpdates) {
          setUpdateState({ kind: "off" });
          return;
        }
        checkUpdate()
          .then((found) => alive && setUpdateState(toUpdateState(found)))
          .catch(() => alive && setUpdateState({ kind: "error" }));
      })
      .catch((error) => alive && setFailed(String(error)));
    getVersion()
      .then((current) => alive && setVersion(current))
      .catch(logError("version"));
    const progress = listen<ProgressEvent>("update-progress", ({ payload }) => {
      const share = payload.total ? Math.min(payload.downloaded / payload.total, 1) : null;
      setUpdateState((state) => (state.kind === "installing" ? { ...state, progress: share } : state));
    });
    const readTarget = () => {
      void takeSettingsTarget().then((target) => {
        if (alive && target === "weather") {
          setSection("dock");
          setWeatherTarget((current) => current + 1);
        }
      }).catch(logError("settings target"));
    };
    // Subscribe before consuming the initial target; the native one-shot state
    // retains requests made before this webview finished loading.
    const navigation = listen("settings-navigation", readTarget).then((unlisten) => {
      if (alive) readTarget();
      return unlisten;
    }).catch(() => {
      if (alive) readTarget();
      return () => { };
    });
    let closing = false;
    const close = getCurrentWindow().onCloseRequested(async (event) => {
      if (!alive || closing) {
        event.preventDefault();
        return;
      }
      closing = true;
      // A change can be buffered or queued while an earlier write finishes.
      let drained: Promise<boolean>;
      do {
        drained = flushSettings();
        if (!await drained) {
          event.preventDefault();
          closing = false;
          return;
        }
      } while (pending.current || writes.current !== drained);
      let drainedDetailed: Promise<boolean>;
      do {
        drainedDetailed = flushDetailed();
        if (!await drainedDetailed) {
          event.preventDefault();
          closing = false;
          return;
        }
      } while (pendingDetailed.current || detailedWrites.current !== drainedDetailed);
    });
    return () => {
      alive = false;
      window.removeEventListener("focus", onFocus);
      window.clearTimeout(timer.current);
      window.clearTimeout(detailedTimer.current);
      window.clearTimeout(resetTimer.current);
      progress.then((unlisten) => unlisten()).catch(() => { });
      navigation.then((unlisten) => unlisten()).catch(() => { });
      close.then((unlisten) => unlisten()).catch(() => { });
    };
  }, [flushSettings, flushDetailed]);

  useEffect(() => {
    if (config && section === "dock" && weatherTarget) {
      const target = document.getElementById("weather-settings");
      if (target) {
        target.scrollIntoView({ block: "start" });
        setWeatherTarget(0);
      }
    }
  }, [!!config, section, weatherTarget]);

  // Shows the change at once and saves the latest value shortly after, so a
  // slider drag does not write the file on every pixel.
  const update = useCallback((patch: Partial<Config>, previewMascot = false) => {
    setConfig((current) => {
      if (!current) return current;
      const next = { ...current, ...patch };
      if (next.magnifiedSize < next.iconSize) next.magnifiedSize = next.iconSize;
      return next;
    });
    pending.current = { ...pending.current, ...patch };
    if ("mascotCharacter" in patch) pendingMascotPreview.current = previewMascot;
    if (timer.current === undefined) {
      timer.current = window.setTimeout(() => void flushSettings(), SAVE_INTERVAL_MS);
    }
  }, [flushSettings]);

  const updateDetailed = useCallback(
    (targetSection: DetailedConfigSection, patch: Record<string, unknown>, replace = false) => {
      if (pendingDetailed.current && pendingDetailed.current.section !== targetSection) {
        void flushDetailed();
      }
      const key = DETAILED_SECTION_TO_KEY[targetSection];
      const baseSection = (detailedRef.current?.[key] ?? {}) as unknown as Record<string, unknown>;
      const mergedSection = replace ? patch : { ...baseSection, ...patch };
      setDetailed((current) => {
        if (!current) return current;
        const nextDetailed = { ...current, [key]: mergedSection } as DetailedConfigs;
        detailedRef.current = nextDetailed;
        return nextDetailed;
      });
      if (!replace) {
        setJsonDraft(null);
        setJsonError(false);
      }
      pendingDetailed.current = {
        section: targetSection,
        payload: mergedSection,
      };
      if (detailedTimer.current === undefined) {
        detailedTimer.current = window.setTimeout(() => void flushDetailed(), SAVE_INTERVAL_MS);
      }
    },
    [flushDetailed],
  );

  const ensureInstalledApps = useCallback(() => {
    if (installedApps !== null) return;
    loadInstalledApps()
      .then((apps) => setInstalledApps(apps))
      .catch(logError("installed apps"));
  }, [installedApps]);

  const createCustomCategory = useCallback(() => {
    const trimmed = newCategoryName.trim();
    if (!trimmed || !config) return;
    const existing = config.startMenuCustomCategories ?? [];
    const baseSlug = trimmed.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "") || "category";
    let id = baseSlug;
    let suffix = 2;
    while (existing.some((cat) => cat.id === id)) id = `${baseSlug}-${suffix++}`;
    const next: CustomStartCategory[] = [...existing, { id, name: trimmed, apps: [] }];
    setNewCategoryName("");
    update({ startMenuCustomCategories: next });
  }, [config, newCategoryName, update]);

  const toggleEditCategory = useCallback((id: string) => {
    setCategoryAppQuery("");
    setEditingCategoryId((current) => {
      const opening = current === id ? null : id;
      if (opening) ensureInstalledApps();
      return opening;
    });
  }, [ensureInstalledApps]);

  const toggleCategoryApp = useCallback((catId: string, appId: string) => {
    if (!config) return;
    const existing = config.startMenuCustomCategories ?? [];
    const next = existing.map((cat) => {
      if (cat.id !== catId) return cat;
      const has = cat.apps.includes(appId);
      return { ...cat, apps: has ? cat.apps.filter((id) => id !== appId) : [...cat.apps, appId] };
    });
    update({ startMenuCustomCategories: next });
  }, [config, update]);

  const deleteCustomCategory = useCallback((id: string) => {
    if (!config) return;
    const existing = config.startMenuCustomCategories ?? [];
    setEditingCategoryId((current) => (current === id ? null : current));
    update({ startMenuCustomCategories: existing.filter((cat) => cat.id !== id) });
  }, [config, update]);

  const toggleHiddenBuiltinCategory = useCallback((id: string) => {
    if (!config) return;
    const existing = config.startMenuHiddenCategories ?? [];
    const next = existing.includes(id)
      ? existing.filter((item) => item !== id)
      : [...existing, id];
    update({ startMenuHiddenCategories: next });
  }, [config, update]);

  const changeAutostart = useCallback((enabled: boolean) => {
    setAutostartState(enabled);
    setAutostart(enabled).catch((error) => {
      setAutostartState(!enabled);
      setFailed(String(error));
    });
  }, []);

  const recheck = useCallback(() => {
    setUpdateState({ kind: "checking" });
    checkUpdate()
      .then((found) => setUpdateState(toUpdateState(found)))
      .catch(() => setUpdateState({ kind: "error" }));
  }, []);

  const install = useCallback((info: UpdateInfo) => {
    setUpdateState({ kind: "installing", info, progress: null });
    // On success the installer replaces this app and this process exits.
    installUpdate().catch(() => setUpdateState({ kind: "installFailed", info }));
  }, []);

  const showNotes = useCallback((info: UpdateInfo) => {
    if (info.notes) openReleaseNotes(info.notes).catch(logError("release notes"));
  }, []);

  const showProject = useCallback(() => {
    openRepository().then(() => setProjectError(false)).catch(() => setProjectError(true));
  }, []);

  // Two clicks: the first arms the button, the second resets. Pinned and
  // recent apps stay; they belong to the user, not to the settings.
  const reset = useCallback(() => {
    if (!confirmingReset) {
      setConfirmingReset(true);
      resetTimer.current = window.setTimeout(() => setConfirmingReset(false), RESET_CONFIRM_MS);
      return;
    }
    window.clearTimeout(resetTimer.current);
    setConfirmingReset(false);
    defaultConfig()
      .then(({ pinned: _pinned, recent: _recent, shortcutsFolder: _folder, ...defaults }) =>
        update(defaults),
      )
      .catch((error) => setFailed(String(error)));
  }, [confirmingReset, update]);

  const appearance = config?.appearance ?? "auto";
  useEffect(() => {
    getCurrentWindow().setTheme(windowTheme(appearance)).catch(logError("window theme"));
  }, [appearance]);

  if (!config) return <div className="window" />;
  const language = resolveLanguage(config.language, config.language === "auto" ? navigator.language : "");
  const t = textsFor(language);
  const durationFormat = new Intl.NumberFormat(config.language === "auto" ? navigator.language : config.language);
  const chooseFolder = () => {
    pickFolder(config.shortcutsFolder)
      .then((folder) => folder && update({ shortcutsFolder: folder }))
      .catch((error) => setFailed(String(error)));
  };
  const chooseClockTarget = () => {
    pickClockTarget(config.menuBarClockTarget ?? null, t.clockTargetApps, t.clockTargetAllFiles)
      .then((target) => target && update({ menuBarClockTarget: target }))
      .catch((error) => setFailed(String(error)));
  };
  const ownMenuBarTheme = config.menuBarAppearance != null;
  const displays = windowsPreferences?.displays ?? [];
  const selectedDisplay = displays.find((display) => display.id.toLowerCase() === config.dockMonitor?.toLowerCase());
  const monitorChoices = [
    { value: "", label: t.dockMonitorAutomatic },
    ...displays.map((display, index) => ({
      value: display.id,
      label: `${index + 1} · ${display.name} · ${display.width} × ${display.height}${display.primary ? ` · ${t.dockMonitorPrimary}` : ""}`,
    })),
  ];
  if (config.dockMonitor && !selectedDisplay) {
    monitorChoices.push({ value: config.dockMonitor, label: t.dockMonitorDisconnected });
  }
  const themeChoices = THEMES.map((theme) => ({
    value: theme,
    label: themeName(t, theme),
    preview: <ThemePreview appearance={theme} wallpaper={wallpaper} />,
  }));
  const appWindow = getCurrentWindow();
  const waiting = pendingUpdate(updateState);
  // An update the user asked for keeps its banner even after "Later".
  const showBanner =
    waiting !== null && (!bannerDismissed || updateState.kind !== "available");

  return (
    <div className="window" lang={language} dir={language === "ar" ? "rtl" : "ltr"}>
      <aside className="sidebar" data-tauri-drag-region>
        <div className="traffic">
          <button
            type="button"
            className="light light-close"
            aria-label={t.close}
            onClick={() => appWindow.close()}
          >
            <svg viewBox="0 0 12 12" className="light-icon" aria-hidden="true">
              <path
                d="M 3.5 3.5 L 8.5 8.5 M 8.5 3.5 L 3.5 8.5"
                stroke="#4c0002"
                strokeWidth="1.2"
                strokeLinecap="round"
              />
            </svg>
          </button>
          <button
            type="button"
            className="light light-minimize"
            aria-label={t.minimize}
            onClick={() => appWindow.minimize()}
          >
            <svg viewBox="0 0 12 12" className="light-icon" aria-hidden="true">
              <path
                d="M 2.5 6 L 9.5 6"
                stroke="#995700"
                strokeWidth="1.3"
                strokeLinecap="round"
              />
            </svg>
          </button>
          <button
            type="button"
            className="light light-zoom"
            aria-label={t.zoom}
            onClick={() => appWindow.toggleMaximize()}
          >
            <svg viewBox="0 0 12 12" className="light-icon" aria-hidden="true">
              <path
                d="M 9.5 2.5 L 9.5 6.5 L 5.5 2.5 Z M 2.5 9.5 L 2.5 5.5 L 6.5 9.5 Z"
                fill="#006500"
              />
            </svg>
          </button>
        </div>
        <nav>
          {SECTIONS.map((id) => (
            <NavItem
              key={id}
              section={id}
              active={section === id}
              onSelect={() => setSection(id)}
              badge={id === "system" && waiting ? t.updateBadge : undefined}
            >
              {sectionTitle(t, id)}
            </NavItem>
          ))}
        </nav>
        <footer className="sidebar-footer">
          <button type="button" className="project-link" onClick={showProject}>
            <SettingIcon name="star" size={20} />
            <span><strong>{t.githubTitle}</strong><span>{t.githubStar}</span></span>
            <SettingIcon name="external" size={12} />
          </button>
          {projectError ? <p className="project-error" role="alert">{t.githubError}</p> : null}
          <div className="sidebar-version"><span>Muelle</span><span>{version ? `v${version}` : ""}</span></div>
        </footer>
      </aside>

      <main className="content">
        <header className="content-title" data-tauri-drag-region>
          {sectionTitle(t, section)}
        </header>
        {showBanner && waiting ? (
          <UpdateBanner
            t={t}
            info={waiting}
            progress={updateState.kind === "installing" ? updateState.progress : null}
            installing={updateState.kind === "installing"}
            failed={updateState.kind === "installFailed"}
            onInstall={() => install(waiting)}
            onLater={() => setBannerDismissed(true)}
            onNotes={() => showNotes(waiting)}
          />
        ) : null}
        <div className="content-body" key={section}>
          {section === "appearance" ? (
            <>
              <Card>
                <VisualChoices<Appearance>
                  label={ownMenuBarTheme ? t.themeDock : t.theme}
                  columns={3}
                  value={config.appearance ?? "auto"}
                  options={themeChoices}
                  onChange={(appearance) => update({ appearance })}
                />
                <p className="card-note row-hint">{ownMenuBarTheme ? t.themeDockHint : t.themeHint}</p>
                <Row icon={<SettingIcon name="menu" />} label={t.menuBarThemeSame} hint={t.menuBarThemeSameHint}>
                  <Toggle
                    label={t.menuBarThemeSame}
                    checked={!ownMenuBarTheme}
                    // Turning it off starts from the dock's theme, so nothing
                    // changes on screen until another theme is chosen.
                    onChange={(same) => update({ menuBarAppearance: same ? null : config.appearance ?? "auto" })}
                  />
                </Row>
                <SubRow label={t.menuBarTheme} stacked open={ownMenuBarTheme}>
                  <VisualChoices<Appearance>
                    label={t.menuBarTheme}
                    hideLabel
                    columns={3}
                    value={config.menuBarAppearance ?? config.appearance ?? "auto"}
                    options={themeChoices}
                    onChange={(menuBarAppearance) => update({ menuBarAppearance })}
                  />
                </SubRow>
              </Card>
              <WallpaperGallery texts={t} onApplied={(image) => {
                wallpaperRevision.current += 1;
                setWallpaper(image);
              }} />
            </>
          ) : section === "dock" ? (
            <>
              <Card title={t.groupAppearance}>
                <VisualChoices<DockPosition>
                  label={t.dockPosition}
                  value={config.dockPosition}
                  options={[
                    { value: "left", label: t.dockPositionLeft, preview: <DockPreview position="left" iconSize={config.iconSize} wallpaper={wallpaper} /> },
                    { value: "bottom", label: t.dockPositionBottom, preview: <DockPreview position="bottom" iconSize={config.iconSize} wallpaper={wallpaper} /> },
                    { value: "right", label: t.dockPositionRight, preview: <DockPreview position="right" iconSize={config.iconSize} wallpaper={wallpaper} /> },
                  ]}
                  onChange={(dockPosition) => update({ dockPosition })}
                />
                <Row label={t.dockMonitor}>
                  <Select label={t.dockMonitor} value={selectedDisplay?.id ?? config.dockMonitor ?? ""}
                    options={monitorChoices} onChange={(dockMonitor) => update({ dockMonitor: dockMonitor || null })} />
                </Row>
                <Row label={t.dockEdgeGap}>
                  <Slider label={t.dockEdgeGap} value={config.dockEdgeGap ?? 8}
                    min={DOCK_EDGE_GAP.min} max={DOCK_EDGE_GAP.max}
                    onChange={(dockEdgeGap) => update({ dockEdgeGap })} />
                </Row>
                <Row label={t.size}>
                  <Slider
                    label={t.size}
                    value={config.iconSize}
                    min={ICON_SIZE.min}
                    max={ICON_SIZE.max}
                    onChange={(iconSize) => update({ iconSize })}
                  />
                </Row>
                <VisualChoices<DockDensity>
                  label={t.dockDensity}
                  value={config.dockDensity ?? "normal"}
                  options={[
                    { value: "compact", label: t.dockDensityCompact, preview: <DockDensityPreview density="compact" /> },
                    { value: "normal", label: t.dockDensityNormal, preview: <DockDensityPreview density="normal" /> },
                    { value: "spacious", label: t.dockDensitySpacious, preview: <DockDensityPreview density="spacious" /> },
                  ]}
                  onChange={(dockDensity) => update({ dockDensity })}
                />
                <Row icon={<SettingIcon name="magnification" />} label={t.magnification} hint={t.magnificationHint}>
                  <Toggle
                    label={t.magnification}
                    checked={config.magnification}
                    onChange={(magnification) => update({ magnification })}
                  />
                </Row>
                <SubRow label={t.magnifiedSize} open={config.magnification}>
                  <Slider
                    label={t.magnifiedSize}
                    value={config.magnifiedSize}
                    min={config.iconSize}
                    max={MAX_MAGNIFIED_SIZE}
                    onChange={(magnifiedSize) => update({ magnifiedSize })}
                  />
                </SubRow>
              </Card>
              <Card title={t.groupBehavior}>
                <VisualChoices<DockHidingMode>
                  label={t.dockHidingMode}
                  value={config.autoHide ? "automatic" : config.smartHide ? "intelligent" : "visible"}
                  options={[
                    { value: "visible", label: t.dockHidingVisible, hint: t.dockHidingVisibleHint, preview: <HidingPreview mode="visible" target="dock" wallpaper={wallpaper} /> },
                    { value: "automatic", label: t.dockHidingAutomatic, hint: t.dockHidingAutomaticHint, preview: <HidingPreview mode="automatic" target="dock" wallpaper={wallpaper} /> },
                    { value: "intelligent", label: t.dockHidingIntelligent, hint: t.dockHidingIntelligentHint, preview: <HidingPreview mode="intelligent" target="dock" wallpaper={wallpaper} /> },
                  ]}
                  onChange={(mode) => update({ autoHide: mode === "automatic", smartHide: mode === "intelligent" })}
                />
                <SubRow label={t.dockAutoHideSpeed} open={config.autoHide || (config.smartHide ?? false)}>
                  <Segmented<DockAutoHideSpeed>
                    label={t.dockAutoHideSpeed}
                    value={config.dockAutoHideSpeed ?? "fast"}
                    options={[
                      { value: "smooth", label: t.dockAutoHideSmooth },
                      { value: "normal", label: t.dockDensityNormal },
                      { value: "fast", label: t.genieSpeedFast },
                    ]}
                    onChange={(dockAutoHideSpeed) => update({ dockAutoHideSpeed })}
                  />
                </SubRow>
                <SubRow
                  label={t.hidingBackground}
                  hint={t.hidingBackgroundHint}
                  open={config.autoHide || (config.smartHide ?? false)}
                >
                  {renderHidingColorControl({
                    label: t.hidingBackground,
                    value: config.dockHidingBackground,
                    resetLabel: t.hidingBackgroundReset,
                    onChange: (dockHidingBackground) => update({ dockHidingBackground }),
                  })}
                </SubRow>
                <SubRow
                  label={t.hidingOpacity}
                  hint={t.hidingOpacityHint}
                  open={config.autoHide || (config.smartHide ?? false)}
                >
                  <Slider
                    label={t.hidingOpacity}
                    unit="%"
                    min={0}
                    max={100}
                    value={config.dockHidingOpacity ?? 82}
                    onChange={(dockHidingOpacity) => update({ dockHidingOpacity })}
                  />
                </SubRow>
                <Row icon={<SettingIcon name="bounce" />} label={t.bounceOnOpen}>
                  <Toggle
                    label={t.bounceOnOpen}
                    checked={config.bounceOnOpen}
                    onChange={(bounceOnOpen) => update({ bounceOnOpen })}
                  />
                </Row>
                <Row icon={<SettingIcon name="mascot" />} label={t.mascot} hint={t.mascotHint}>
                  <Toggle
                    label={t.mascot}
                    checked={config.mascot}
                    onChange={(mascot) => update({ mascot })}
                  />
                </Row>
                <SubRow label={t.mascotCharacter} stacked open={config.mascot}>
                  <VisualChoices<MascotCharacter>
                    label={t.mascotCharacter}
                    hideLabel
                    columns={3}
                    value={config.mascotCharacter ?? "santa"}
                    options={[
                      { value: "santa", label: t.mascotSanta, preview: <MascotPreview character="santa" enabled={animations && config.mascot} /> },
                      { value: "crab", label: t.mascotCrab, preview: <MascotPreview character="crab" enabled={animations && config.mascot} /> },
                      { value: "cat", label: t.mascotCat, preview: <MascotPreview character="cat" enabled={animations && config.mascot} /> },
                      { value: "fox", label: t.mascotFox, preview: <MascotPreview character="fox" enabled={animations && config.mascot} /> },
                      { value: "capybara", label: t.mascotCapybara, preview: <MascotPreview character="capybara" enabled={animations && config.mascot} /> },
                      { value: "mochi", label: t.mascotMochi, preview: <MascotPreview character="mochi" enabled={animations && config.mascot} /> },
                      { value: "girl", label: t.mascotGirl, preview: <MascotPreview character="girl" enabled={animations && config.mascot} /> },
                    ]}
                    onChange={(mascotCharacter) => update({ mascotCharacter }, true)}
                    onReselect={(mascotCharacter) => update({ mascotCharacter }, true)}
                  />
                </SubRow>
                <SubRow label={t.mascotAlwaysVisible} hint={t.mascotAlwaysVisibleHint} open={config.mascot}>
                  <Toggle
                    label={t.mascotAlwaysVisible}
                    checked={config.mascotAlwaysVisible ?? true}
                    onChange={(mascotAlwaysVisible) => update({ mascotAlwaysVisible })}
                  />
                </SubRow>
                <SubRow label={t.mascotBreak} hint={t.mascotBreakHint} open={config.mascot}>
                  <Toggle
                    label={t.mascotBreak}
                    checked={config.mascotBreakReminder ?? false}
                    onChange={(mascotBreakReminder) => update({ mascotBreakReminder })}
                  />
                </SubRow>
                <Row icon={<SettingIcon name="indicators" />} label={t.showIndicators}>
                  <Toggle
                    label={t.showIndicators}
                    checked={config.showIndicators}
                    onChange={(showIndicators) => update({ showIndicators })}
                  />
                </Row>
                <Row icon={<SettingIcon name="recents" />} label={t.showRecents} hint={t.showRecentsHint}>
                  <Toggle
                    label={t.showRecents}
                    checked={config.showRecents}
                    onChange={(showRecents) => update({ showRecents })}
                  />
                </Row>
                <Row icon={<SettingIcon name="jumpList" />} label={t.jumpLists} hint={t.jumpListsHint}>
                  <Toggle
                    label={t.jumpLists}
                    checked={config.jumpLists}
                    onChange={(jumpLists) => update({ jumpLists })}
                  />
                </Row>
                <Row icon={<SettingIcon name="media" />} label={t.dockMediaControls} hint={t.dockMediaControlsHint}>
                  <Toggle
                    label={t.dockMediaControls}
                    checked={config.dockMediaControls ?? true}
                    onChange={(dockMediaControls) => update({ dockMediaControls })}
                  />
                </Row>
                <Row icon={<SettingIcon name="indicators" />} label={t.dockSyncTaskbarPins} hint={t.dockSyncTaskbarPinsHint}>
                  <Toggle
                    label={t.dockSyncTaskbarPins}
                    checked={config.dockSyncTaskbarPins ?? false}
                    onChange={(dockSyncTaskbarPins) => update({ dockSyncTaskbarPins })}
                  />
                </Row>
                <Row icon={<SettingIcon name="recents" />} label={t.dockHideSystemHosts} hint={t.dockHideSystemHostsHint}>
                  <Toggle
                    label={t.dockHideSystemHosts}
                    checked={config.dockHideSystemHosts ?? true}
                    onChange={(dockHideSystemHosts) => update({ dockHideSystemHosts })}
                  />
                </Row>
              </Card>
              <div id="weather-settings">
                <WeatherSettings config={config} texts={t} onChange={update} />
              </div>
              <Card title={t.dockClockTitle}>
                <Row icon={<SettingIcon name="clock" />} label={t.dockClock} hint={t.dockClockHint}>
                  <Toggle
                    label={t.dockClock}
                    checked={config.dockClock ?? true}
                    onChange={(dockClock) => update({ dockClock })}
                  />
                </Row>
                <SubRow label={t.dockClockPosition} open={config.dockClock ?? true}>
                  <Select<DockWidgetPosition>
                    label={t.dockClockPosition}
                    value={config.dockClockPosition ?? "dockRight"}
                    onChange={(dockClockPosition) => update({ dockClockPosition })}
                    options={[
                      { value: "farLeft", label: t.dockPosFarLeft },
                      { value: "dockLeft", label: t.dockPosDockLeft },
                      { value: "dockRight", label: t.dockPosDockRight },
                      { value: "farRight", label: t.dockPosFarRight },
                    ]}
                  />
                </SubRow>
              </Card>
              <Card>
                <FeatureTiles
                  label={t.dockItems}
                  columns={4}
                >
                  <FeatureTile key="start" label={t.showStart} preview={<DockItemPreview item="start" />} checked={config.showStart ?? true} onChange={(showStart) => update({ showStart })} />
                  <FeatureTile key="explorer" label={t.pinExplorer} hint={t.pinExplorerHint} preview={<DockItemPreview item="explorer" />} checked={config.pinExplorer ?? true} onChange={(pinExplorer) => update({ pinExplorer })} />
                  <FeatureTile key="downloads" label={t.showDownloads} preview={<DockItemPreview item="downloads" />} checked={config.showDownloads ?? true} onChange={(showDownloads) => update({ showDownloads })} />
                  <FeatureTile key="trash" label={t.showTrash} preview={<DockItemPreview item="trash" />} checked={config.showTrash ?? true} onChange={(showTrash) => update({ showTrash })} />
                </FeatureTiles>
              </Card>
              <Card>
                <Row icon={<SettingIcon name="folder" />} label={t.shortcutsFolder} hint={config.shortcutsFolder ?? t.shortcutsFolderHint}>
                  <div className="push-group">
                    {config.shortcutsFolder ? (
                      <button type="button" className="push" onClick={() => update({ shortcutsFolder: null })}>
                        {t.shortcutsFolderRemove}
                      </button>
                    ) : null}
                    <button type="button" className="push" onClick={chooseFolder}>
                      {t.shortcutsFolderChoose}
                    </button>
                  </div>
                </Row>
              </Card>
              <Card title={t.startMenuTitle}>
                <Row icon={<SettingIcon name="start" />} label={t.startMenuCustom} hint={t.startMenuCustomHint}>
                  <Toggle
                    label={t.startMenuCustom}
                    checked={config.startMenuCustom ?? true}
                    onChange={(startMenuCustom) => update({ startMenuCustom })}
                  />
                </Row>
                <SubRow label={t.startMenuLayout} open={config.startMenuCustom ?? true}>
                  <Segmented<StartMenuLayout>
                    label={t.startMenuLayout}
                    value={config.startMenuLayout ?? "grid"}
                    options={[
                      { value: "grid", label: t.startMenuLayoutGrid },
                      { value: "categories", label: t.startMenuLayoutCategories },
                    ]}
                    onChange={(startMenuLayout) => update({ startMenuLayout })}
                  />
                </SubRow>
                <SubRow label={t.startMenuSize} open={config.startMenuCustom ?? true}>
                  <Segmented<StartMenuSize>
                    label={t.startMenuSize}
                    value={config.startMenuSize ?? "normal"}
                    options={[
                      { value: "compact", label: t.startMenuSizeCompact },
                      { value: "normal", label: t.startMenuSizeNormal },
                      { value: "large", label: t.startMenuSizeLarge },
                    ]}
                    onChange={(startMenuSize) => update({ startMenuSize })}
                  />
                </SubRow>
                <SubRow label={t.startMenuShowSearch} open={config.startMenuCustom ?? true}>
                  <Toggle
                    label={t.startMenuShowSearch}
                    checked={config.startMenuShowSearch ?? true}
                    onChange={(startMenuShowSearch) => update({ startMenuShowSearch })}
                  />
                </SubRow>
                <SubRow
                  label={t.startMenuPrioritizeFrequent}
                  hint={t.startMenuPrioritizeFrequentHint}
                  open={config.startMenuCustom ?? true}
                >
                  <Toggle
                    label={t.startMenuPrioritizeFrequent}
                    checked={config.startMenuPrioritizeFrequent ?? true}
                    onChange={(startMenuPrioritizeFrequent) =>
                      update({ startMenuPrioritizeFrequent })
                    }
                  />
                </SubRow>
                <SubRow label={t.startMenuShowPinned} hint={t.startMenuShowPinnedHint} open={config.startMenuCustom ?? true}>
                  <Toggle
                    label={t.startMenuShowPinned}
                    checked={config.startMenuShowPinned ?? true}
                    onChange={(startMenuShowPinned) => update({ startMenuShowPinned })}
                  />
                </SubRow>
                <SubRow
                  label={t.startMenuPinnedScroll}
                  hint={t.startMenuPinnedScrollHint}
                  open={(config.startMenuCustom ?? true) && (config.startMenuShowPinned ?? true)}
                >
                  <Toggle
                    label={t.startMenuPinnedScroll}
                    checked={config.startMenuPinnedScroll ?? true}
                    onChange={(startMenuPinnedScroll) => update({ startMenuPinnedScroll })}
                  />
                </SubRow>
                <SubRow
                  label={t.startMenuPinnedMax}
                  hint={t.startMenuPinnedMaxHint}
                  open={(config.startMenuCustom ?? true) && (config.startMenuShowPinned ?? true)}
                >
                  <Slider
                    label={t.startMenuPinnedMax}
                    unit=""
                    min={START_PINNED_MAX.min}
                    max={START_PINNED_MAX.max}
                    value={config.startMenuPinnedMax ?? 0}
                    onChange={(startMenuPinnedMax) => update({ startMenuPinnedMax })}
                  />
                </SubRow>
                <SubRow label={t.startMenuShowFooter} hint={t.startMenuShowFooterHint} open={config.startMenuCustom ?? true}>
                  <Toggle
                    label={t.startMenuShowFooter}
                    checked={config.startMenuShowFooter ?? true}
                    onChange={(startMenuShowFooter) => update({ startMenuShowFooter })}
                  />
                </SubRow>
                <SubRow label={t.startMenuContextMenu} hint={t.startMenuContextMenuHint} stacked open={config.startMenuCustom ?? true}>
                  <div className="context-menu-grid">
                    {(
                      [
                        ["open", t.startMenuContextOpen],
                        ["runAsAdmin", t.startMenuContextRunAsAdmin],
                        ["pinToStart", t.startMenuContextPinToStart],
                        ["pinToDock", t.startMenuContextPinToDock],
                        ["createDesktopShortcut", t.startMenuContextDesktopShortcut],
                        ["uninstall", t.startMenuContextUninstall],
                      ] as const
                    ).map(([key, itemLabel]) => {
                      const ctxMenu = config.startMenuContextMenu ?? DEFAULT_START_CONTEXT_MENU;
                      return (
                        <label key={key} className="category-app-item">
                          <input
                            type="checkbox"
                            aria-label={itemLabel}
                            checked={ctxMenu[key]}
                            onChange={(event) =>
                              update({
                                startMenuContextMenu: { ...ctxMenu, [key]: event.target.checked },
                              })
                            }
                          />
                          <span>{itemLabel}</span>
                        </label>
                      );
                    })}
                  </div>
                </SubRow>
                <SubRow label={t.startMenuDirectUninstall} hint={t.startMenuDirectUninstallHint} open={config.startMenuCustom ?? true}>
                  <Toggle
                    label={t.startMenuDirectUninstall}
                    checked={config.startMenuDirectUninstall ?? false}
                    onChange={(startMenuDirectUninstall) => update({ startMenuDirectUninstall })}
                  />
                </SubRow>
                <SubRow label={t.startMenuCategoryShowAll} hint={t.startMenuCategoryShowAllHint} open={config.startMenuCustom ?? true}>
                  <Toggle
                    label={t.startMenuCategoryShowAll}
                    checked={config.startMenuCategoryShowAll ?? false}
                    onChange={(startMenuCategoryShowAll) => update({ startMenuCategoryShowAll })}
                  />
                </SubRow>
                <SubRow
                  label={t.startMenuCategoryLimit}
                  hint={t.startMenuCategoryLimitHint}
                  open={(config.startMenuCustom ?? true) && !(config.startMenuCategoryShowAll ?? false)}
                >
                  <Slider
                    label={t.startMenuCategoryLimit}
                    unit=""
                    value={config.startMenuCategoryLimit ?? 6}
                    min={START_CATEGORY_LIMIT.min}
                    max={START_CATEGORY_LIMIT.max}
                    onChange={(startMenuCategoryLimit) => update({ startMenuCategoryLimit })}
                  />
                </SubRow>
                <SubRow label={t.startMenuCustomCategories} hint={t.startMenuCustomCategoriesHint} stacked open={config.startMenuCustom ?? true}>
                  <div className="category-manager">
                    <div className="category-create">
                      <input
                        type="text"
                        aria-label={t.startMenuCustomCategoryName}
                        placeholder={t.startMenuCustomCategoryName}
                        value={newCategoryName}
                        onChange={(event) => setNewCategoryName(event.target.value)}
                        onKeyDown={(event) => { if (event.key === "Enter") { event.preventDefault(); createCustomCategory(); } }}
                      />
                      <button type="button" className="push" onClick={createCustomCategory}>
                        {t.startMenuCustomCategoryAdd}
                      </button>
                    </div>
                    <div className="category-builtin-list" aria-label={t.startMenuBuiltInCategories}>
                      {(
                        [
                          ["productivity", t.startCatProductivity],
                          ["developer", t.startCatDeveloper],
                          ["creativity", t.startCatCreativity],
                          ["utilities", t.startCatUtilities],
                          ["other", t.startCatOther],
                        ] as const
                      ).map(([id, catLabel]) => {
                        const hidden = (config.startMenuHiddenCategories ?? []).includes(id);
                        return (
                          <div key={id} className="category-card">
                            <div className="category-card-head">
                              <div className="category-card-meta">
                                <strong>{catLabel}</strong>
                              </div>
                              <div className="category-card-actions">
                                <button type="button" className="push" onClick={() => toggleHiddenBuiltinCategory(id)}>
                                  {hidden ? t.startMenuCategoryRestore : t.startMenuCategoryHide}
                                </button>
                              </div>
                            </div>
                          </div>
                        );
                      })}
                    </div>
                    {(config.startMenuCustomCategories ?? []).map((cat) => {
                      const editing = editingCategoryId === cat.id;
                      const needle = categoryAppQuery.trim().toLowerCase();
                      const filtered = (installedApps ?? []).filter(
                        (app) => !needle || app.name.toLowerCase().includes(needle) || app.id.toLowerCase().includes(needle),
                      );
                      return (
                        <div key={cat.id} className="category-card">
                          <div className="category-card-head">
                            <div className="category-card-meta">
                              <strong>{cat.name}</strong>
                              <span>{cat.apps.length}</span>
                            </div>
                            <div className="category-card-actions">
                              <button type="button" className="push" onClick={() => toggleEditCategory(cat.id)}>
                                {editing ? t.startMenuCustomCategoryDone : t.startMenuCustomCategoryEdit}
                              </button>
                              <button type="button" className="push" onClick={() => deleteCustomCategory(cat.id)}>
                                {t.startMenuCustomCategoryDelete}
                              </button>
                            </div>
                          </div>
                          {editing ? (
                            <>
                              <input
                                type="search"
                                className="category-app-search"
                                aria-label={t.startMenuCustomCategorySearch}
                                placeholder={t.startMenuCustomCategorySearch}
                                value={categoryAppQuery}
                                onChange={(event) => setCategoryAppQuery(event.target.value)}
                              />
                              <div className="category-app-grid">
                                {filtered.map((app) => (
                                  <label key={app.id} className="category-app-item">
                                    <input
                                      type="checkbox"
                                      aria-label={app.name}
                                      checked={cat.apps.includes(app.id)}
                                      onChange={() => toggleCategoryApp(cat.id, app.id)}
                                    />
                                    <span>{app.name}</span>
                                  </label>
                                ))}
                              </div>
                            </>
                          ) : null}
                        </div>
                      );
                    })}
                  </div>
                </SubRow>
                <SubRow label={t.startMenuDirectUninstall} hint={t.startMenuDirectUninstallHint} open={config.startMenuCustom ?? true}>
                  <Toggle
                    label={t.startMenuDirectUninstall}
                    checked={config.startMenuDirectUninstall ?? false}
                    onChange={(startMenuDirectUninstall) => update({ startMenuDirectUninstall })}
                  />
                </SubRow>
                <SubRow label={t.startMenuThemeSame} hint={t.startMenuThemeSameHint} open={config.startMenuCustom ?? true}>
                  <Toggle
                    label={t.startMenuThemeSame}
                    checked={config.startMenuAppearance == null}
                    onChange={(same) => update({ startMenuAppearance: same ? null : config.appearance ?? "auto" })}
                  />
                </SubRow>
                <SubRow label={t.startMenuTheme} stacked open={(config.startMenuCustom ?? true) && config.startMenuAppearance != null}>
                  <VisualChoices<Appearance>
                    label={t.startMenuTheme}
                    hideLabel
                    columns={3}
                    value={config.startMenuAppearance ?? config.appearance ?? "auto"}
                    options={themeChoices}
                    onChange={(startMenuAppearance) => update({ startMenuAppearance })}
                  />
                </SubRow>
              </Card>
            </>
          ) : section === "windows" ? (
            <>
              <Card title={t.groupMinimize}>
                <Row icon={<SettingIcon name="genie" />} label={t.genie} hint={t.genieHint}>
                  <Toggle
                    label={t.genie}
                    checked={config.genie}
                    onChange={(genie) => update({ genie })}
                  />
                </Row>
                <SubRow label={t.genieSpeed} open={config.genie} stacked>
                  <VisualChoices<GenieSpeed>
                    label={t.genieSpeed}
                    hideLabel
                    value={config.genieSpeed}
                    options={[
                      { value: "normal", label: t.genieSpeedNormal, preview: <SpeedPreview speed="normal" />, detail: `${durationFormat.format(0.5)} s` },
                      { value: "fast", label: t.genieSpeedFast, preview: <SpeedPreview speed="fast" />, detail: `${durationFormat.format(0.35)} s` },
                      { value: "faster", label: t.genieSpeedFaster, preview: <SpeedPreview speed="faster" />, detail: `${durationFormat.format(0.25)} s` },
                    ]}
                    onChange={(genieSpeed) => update({ genieSpeed })}
                  />
                </SubRow>
                <SubRow label={t.genieOff} hint={t.genieOffHint} open={config.genie && !animations}>
                  <button type="button" className="push" onClick={() => void openAnimationSettings()}>
                    {t.genieOffAction}
                  </button>
                </SubRow>
                <Row icon={<SettingIcon name="windows" />} label={t.showMinimized} hint={t.showMinimizedHint}>
                  <Toggle
                    label={t.showMinimized}
                    checked={config.showMinimized}
                    onChange={(showMinimized) => update({ showMinimized })}
                  />
                </Row>
              </Card>
              <Card>
                <Row label={t.showOtherWorkspaces} hint={t.showOtherWorkspacesHint}>
                  <Toggle
                    label={t.showOtherWorkspaces}
                    checked={config.showOtherWorkspaces ?? false}
                    onChange={(showOtherWorkspaces) => update({ showOtherWorkspaces })}
                  />
                </Row>
              </Card>
              <Card title={t.altTabTitle}>
                <Row icon={<SettingIcon name="windows" />} label={t.altTabCustom} hint={t.altTabCustomHint}>
                  <Toggle
                    label={t.altTabCustom}
                    checked={config.altTabCustom ?? true}
                    onChange={(altTabCustom) => update({ altTabCustom })}
                  />
                </Row>
                <SubRow label={t.altTabShowThumbnails} open={config.altTabCustom ?? true}>
                  <Toggle
                    label={t.altTabShowThumbnails}
                    checked={config.altTabShowThumbnails ?? true}
                    onChange={(altTabShowThumbnails) => update({ altTabShowThumbnails })}
                  />
                </SubRow>
                <SubRow label={t.altTabShowTitles} open={config.altTabCustom ?? true}>
                  <Toggle
                    label={t.altTabShowTitles}
                    checked={config.altTabShowTitles ?? true}
                    onChange={(altTabShowTitles) => update({ altTabShowTitles })}
                  />
                </SubRow>
                <SubRow label={t.altTabMaxColumns} hint={t.altTabMaxColumnsHint} open={config.altTabCustom ?? true}>
                  <Slider
                    label={t.altTabMaxColumns}
                    unit=""
                    value={config.altTabMaxColumns ?? 5}
                    min={ALT_TAB_COLUMNS.min}
                    max={ALT_TAB_COLUMNS.max}
                    onChange={(altTabMaxColumns) => update({ altTabMaxColumns })}
                  />
                </SubRow>
                <SubRow label={t.altTabThemeSame} hint={t.altTabThemeSameHint} open={config.altTabCustom ?? true}>
                  <Toggle
                    label={t.altTabThemeSame}
                    checked={config.altTabAppearance == null}
                    onChange={(same) => update({ altTabAppearance: same ? null : config.appearance ?? "auto" })}
                  />
                </SubRow>
                <SubRow label={t.altTabTheme} stacked open={(config.altTabCustom ?? true) && config.altTabAppearance != null}>
                  <VisualChoices<Appearance>
                    label={t.altTabTheme}
                    hideLabel
                    columns={3}
                    value={config.altTabAppearance ?? config.appearance ?? "auto"}
                    options={themeChoices}
                    onChange={(altTabAppearance) => update({ altTabAppearance })}
                  />
                </SubRow>
              </Card>
              <Card title={t.winTabTitle}>
                <Row icon={<SettingIcon name="windows" />} label={t.winTabCustom} hint={t.winTabCustomHint}>
                  <Toggle
                    label={t.winTabCustom}
                    checked={config.winTabCustom ?? true}
                    onChange={(winTabCustom) => update({ winTabCustom })}
                  />
                </Row>
                <SubRow label={t.winTabShowDesktops} open={config.winTabCustom ?? true}>
                  <Toggle
                    label={t.winTabShowDesktops}
                    checked={config.winTabShowDesktops ?? true}
                    onChange={(winTabShowDesktops) => update({ winTabShowDesktops })}
                  />
                </SubRow>
                <SubRow label={t.winTabShowThumbnails} open={config.winTabCustom ?? true}>
                  <Toggle
                    label={t.winTabShowThumbnails}
                    checked={config.winTabShowThumbnails ?? true}
                    onChange={(winTabShowThumbnails) => update({ winTabShowThumbnails })}
                  />
                </SubRow>
                <SubRow label={t.winTabThemeSame} hint={t.winTabThemeSameHint} open={config.winTabCustom ?? true}>
                  <Toggle
                    label={t.winTabThemeSame}
                    checked={config.winTabAppearance == null}
                    onChange={(same) => update({ winTabAppearance: same ? null : config.appearance ?? "auto" })}
                  />
                </SubRow>
                <SubRow label={t.winTabTheme} stacked open={(config.winTabCustom ?? true) && config.winTabAppearance != null}>
                  <VisualChoices<Appearance>
                    label={t.winTabTheme}
                    hideLabel
                    columns={3}
                    value={config.winTabAppearance ?? config.appearance ?? "auto"}
                    options={themeChoices}
                    onChange={(winTabAppearance) => update({ winTabAppearance })}
                  />
                </SubRow>
              </Card>
            </>
          ) : section === "menubar" ? (
            <>
              <Card>
                <Row icon={<SettingIcon name="menu" />} label={t.menuBarShow} hint={t.menuBarHint}>
                  <Toggle
                    label={t.menuBarShow}
                    checked={config.menuBar}
                    onChange={(menuBar) => update({ menuBar })}
                  />
                </Row>
                <SubRow label={t.menuBarHidingMode} stacked open={config.menuBar}>
                  <VisualChoices<DockHidingMode>
                    label={t.menuBarHidingMode}
                    hideLabel
                    value={config.menuBarAutoHide ? "automatic" : config.menuBarSmartHide ? "intelligent" : "visible"}
                    options={[
                      { value: "visible", label: t.dockHidingVisible, hint: t.menuBarHidingVisibleHint, preview: <HidingPreview mode="visible" target="bar" wallpaper={wallpaper} /> },
                      { value: "automatic", label: t.dockHidingAutomatic, hint: t.menuBarAutoHideHint, preview: <HidingPreview mode="automatic" target="bar" wallpaper={wallpaper} /> },
                      { value: "intelligent", label: t.dockHidingIntelligent, hint: t.menuBarHidingIntelligentHint, preview: <HidingPreview mode="intelligent" target="bar" wallpaper={wallpaper} /> },
                    ]}
                    onChange={(mode) => update({ menuBarAutoHide: mode === "automatic", menuBarSmartHide: mode === "intelligent" })}
                  />
                </SubRow>
                <SubRow
                  label={t.menuBarKeepWindowsBelow}
                  hint={t.menuBarKeepWindowsBelowHint}
                  open={config.menuBar && (config.menuBarAutoHide || (config.menuBarSmartHide ?? false))}
                >
                  <Toggle
                    label={t.menuBarKeepWindowsBelow}
                    checked={config.menuBarKeepWindowsBelow ?? true}
                    onChange={(menuBarKeepWindowsBelow) => update({ menuBarKeepWindowsBelow })}
                  />
                </SubRow>
                <SubRow
                  label={t.hidingBackground}
                  hint={t.hidingBackgroundHint}
                  open={config.menuBar && (config.menuBarAutoHide || (config.menuBarSmartHide ?? false))}
                >
                  {renderHidingColorControl({
                    label: t.hidingBackground,
                    value: config.menuBarHidingBackground,
                    resetLabel: t.hidingBackgroundReset,
                    onChange: (menuBarHidingBackground) => update({ menuBarHidingBackground }),
                  })}
                </SubRow>
                <SubRow
                  label={t.hidingOpacity}
                  hint={t.hidingOpacityHint}
                  open={config.menuBar && (config.menuBarAutoHide || (config.menuBarSmartHide ?? false))}
                >
                  <Slider
                    label={t.hidingOpacity}
                    unit="%"
                    min={0}
                    max={100}
                    value={config.menuBarHidingOpacity ?? 82}
                    onChange={(menuBarHidingOpacity) => update({ menuBarHidingOpacity })}
                  />
                </SubRow>
                <SubRow label={t.menuBarContent} stacked open={config.menuBar}>
                  <FeatureTiles label={t.menuBarContent} hideLabel>
                    <FeatureTile key="music" label={t.menuBarMusic} hint={t.menuBarMusicHint} preview={<MusicTilePreview />} checked={config.menuBarMusic} onChange={(menuBarMusic) => update({ menuBarMusic })} />
                    <FeatureTile key="ai" label={t.aiUsage} hint={t.aiUsageHint} preview={<UsageTilePreview />} checked={config.aiUsage} onChange={(aiUsage) => update({ aiUsage })} />
                    <FeatureTile key="accessories" label={t.accessoryBattery} hint={t.accessoryBatteryHint} preview={<AccessoriesTilePreview />} checked={config.accessoryBattery} onChange={(accessoryBattery) => update({ accessoryBattery })} />
                    <FeatureTile key="monitor" label={t.menuBarSystemMonitor} hint={t.menuBarSystemMonitorHint} preview={<MonitorTilePreview />} checked={config.menuBarSystemMonitor ?? false} onChange={(menuBarSystemMonitor) => update({ menuBarSystemMonitor })} />
                    <FeatureTile key="notifications" label={t.menuBarNotifications} hint={t.menuBarNotificationsHint} preview={<NotificationsTilePreview />} checked={config.menuBarNotifications ?? false} onChange={(menuBarNotifications) => update({ menuBarNotifications })} />
                    <FeatureTile key="displays" label={t.menuBarAllDisplays} hint={t.menuBarAllDisplaysHint} preview={<DisplaysTilePreview />} checked={config.menuBarAllDisplays ?? true} onChange={(menuBarAllDisplays) => update({ menuBarAllDisplays })} />
                  </FeatureTiles>
                </SubRow>
                <SubRow
                  label={t.islandStyle}
                  stacked
                  open={config.menuBar && (config.menuBarMusic || config.aiUsage)}
                >
                  <VisualChoices<IslandStyle>
                    label={t.islandStyle}
                    hideLabel
                    value={config.menuBarIslandStyle}
                    options={[
                      { value: "notch", label: t.islandStyleNotch, preview: <IslandPreview style="notch" wallpaper={wallpaper} /> },
                      { value: "bubble", label: t.islandStyleBubble, preview: <IslandPreview style="bubble" wallpaper={wallpaper} /> },
                    ]}
                    onChange={(menuBarIslandStyle) => update({ menuBarIslandStyle })}
                  />
                </SubRow>
                <SubRow
                  label={t.islandHoverExpand}
                  hint={t.islandHoverExpandHint}
                  open={config.menuBar && (config.menuBarMusic || config.aiUsage)}
                >
                  <Toggle
                    label={t.islandHoverExpand}
                    checked={config.menuBarIslandHoverExpand ?? false}
                    onChange={(menuBarIslandHoverExpand) => update({ menuBarIslandHoverExpand })}
                  />
                </SubRow>
                <SubRow label={t.clockTarget} hint={config.menuBarClockTarget ?? t.clockTargetDefault} open={config.menuBar}>
                  <div className="push-group">
                    {config.menuBarClockTarget ? (
                      <button type="button" className="push" onClick={() => update({ menuBarClockTarget: null })}>
                        {t.clockTargetReset}
                      </button>
                    ) : null}
                    <button type="button" className="push" onClick={chooseClockTarget}>
                      {t.clockTargetChoose}
                    </button>
                  </div>
                </SubRow>
                <SubRow
                  label={t.accessoryWidgetOnClick}
                  hint={t.accessoryWidgetOnClickHint}
                  open={config.menuBar && config.accessoryBattery}
                >
                  <Toggle
                    label={t.accessoryWidgetOnClick}
                    checked={config.accessoryWidgetOnClick ?? true}
                    onChange={(accessoryWidgetOnClick) => update({ accessoryWidgetOnClick })}
                  />
                </SubRow>
                <SubRow
                  label={t.accessoryWidgetThemeSame}
                  hint={t.accessoryWidgetThemeSameHint}
                  open={config.menuBar && config.accessoryBattery && (config.accessoryWidgetOnClick ?? true)}
                >
                  <Toggle
                    label={t.accessoryWidgetThemeSame}
                    checked={config.accessoryWidgetAppearance == null}
                    onChange={(same) => update({ accessoryWidgetAppearance: same ? null : config.appearance ?? "auto" })}
                  />
                </SubRow>
                <SubRow
                  label={t.accessoryWidgetTheme}
                  stacked
                  open={config.menuBar && config.accessoryBattery && (config.accessoryWidgetOnClick ?? true) && config.accessoryWidgetAppearance != null}
                >
                  <VisualChoices<Appearance>
                    label={t.accessoryWidgetTheme}
                    hideLabel
                    columns={3}
                    value={config.accessoryWidgetAppearance ?? config.appearance ?? "auto"}
                    options={themeChoices}
                    onChange={(accessoryWidgetAppearance) => update({ accessoryWidgetAppearance })}
                  />
                </SubRow>
                <SubRow label={t.menuBarRightItems} hint={t.menuBarRightItemsHint} stacked open={config.menuBar}>
                  <div className="context-menu-grid">
                    {(
                      [
                        ["clock", t.menuBarRightItemClock],
                        ["controlCenter", t.menuBarRightItemControlCenter],
                        ["privacy", t.menuBarRightItemPrivacy],
                        ["search", t.menuBarRightItemSearch],
                        ["bluetooth", t.menuBarRightItemBluetooth],
                        ["network", t.menuBarRightItemNetwork],
                        ["sound", t.menuBarRightItemSound],
                        ["battery", t.menuBarRightItemBattery],
                        ["accessories", t.menuBarRightItemAccessories],
                        ["inputLanguage", t.menuBarRightItemInputLanguage],
                        ["trayIcons", t.menuBarRightItemTrayIcons],
                        ["hiddenIcons", t.menuBarRightItemHiddenIcons],
                        ["taskView", t.menuBarRightItemTaskView],
                        ["widgets", t.menuBarRightItemWidgets],
                      ] as const
                    ).map(([key, itemLabel]) => {
                      const rightItems = config.menuBarRightItems ?? DEFAULT_MENUBAR_RIGHT_ITEMS;
                      return (
                        <label key={key} className="category-app-item">
                          <input
                            type="checkbox"
                            aria-label={itemLabel}
                            checked={rightItems[key]}
                            onChange={(event) =>
                              update({
                                menuBarRightItems: { ...rightItems, [key]: event.target.checked },
                              })
                            }
                          />
                          <span>{itemLabel}</span>
                        </label>
                      );
                    })}
                  </div>
                </SubRow>
              </Card>
              <Card title={t.notificationCenterTitle}>
                <Row icon={<SettingIcon name="notifications" />} label={t.notificationsCustomToasts} hint={t.notificationsCustomToastsHint}>
                  <Toggle
                    label={t.notificationsCustomToasts}
                    checked={config.notificationsCustomToasts ?? true}
                    onChange={(notificationsCustomToasts) => update({ notificationsCustomToasts })}
                  />
                </Row>
                <Row icon={<SettingIcon name="notifications" />} label={t.menuBarNotificationCenter} hint={t.menuBarNotificationCenterHint}>
                  <Toggle
                    label={t.menuBarNotificationCenter}
                    checked={config.menuBarNotificationCenter ?? true}
                    onChange={(menuBarNotificationCenter) => update({ menuBarNotificationCenter })}
                  />
                </Row>
                <SubRow label={t.notificationCenterNotifications} hint={t.notificationCenterNotificationsHint} open={config.menuBarNotificationCenter ?? true}>
                  <Toggle
                    label={t.notificationCenterNotifications}
                    checked={config.notificationCenterShowNotifications ?? true}
                    onChange={(notificationCenterShowNotifications) => update({ notificationCenterShowNotifications })}
                  />
                </SubRow>
                <SubRow label={t.notificationCenterCalendar} open={config.menuBarNotificationCenter ?? true}>
                  <Toggle
                    label={t.notificationCenterCalendar}
                    checked={config.notificationCenterShowCalendar ?? true}
                    onChange={(notificationCenterShowCalendar) => update({ notificationCenterShowCalendar })}
                  />
                </SubRow>
                <SubRow label={t.notificationCenterFocus} hint={t.notificationCenterFocusHint} open={config.menuBarNotificationCenter ?? true}>
                  <Toggle
                    label={t.notificationCenterFocus}
                    checked={config.notificationCenterShowFocus ?? true}
                    onChange={(notificationCenterShowFocus) => update({ notificationCenterShowFocus })}
                  />
                </SubRow>
                <SubRow label={t.notificationCenterWeekStart} open={(config.menuBarNotificationCenter ?? true) && (config.notificationCenterShowCalendar ?? true)}>
                  <Segmented<WeekStart>
                    label={t.notificationCenterWeekStart}
                    value={config.notificationCenterWeekStart ?? "monday"}
                    options={[
                      { value: "monday", label: t.weekStartMonday },
                      { value: "sunday", label: t.weekStartSunday },
                    ]}
                    onChange={(notificationCenterWeekStart) => update({ notificationCenterWeekStart })}
                  />
                </SubRow>
                <SubRow label={t.notificationCenterThemeSame} hint={t.notificationCenterThemeSameHint} open={config.menuBarNotificationCenter ?? true}>
                  <Toggle
                    label={t.notificationCenterThemeSame}
                    checked={config.notificationCenterAppearance == null}
                    onChange={(same) => update({ notificationCenterAppearance: same ? null : config.appearance ?? "auto" })}
                  />
                </SubRow>
                <SubRow label={t.notificationCenterTheme} stacked open={(config.menuBarNotificationCenter ?? true) && config.notificationCenterAppearance != null}>
                  <VisualChoices<Appearance>
                    label={t.notificationCenterTheme}
                    hideLabel
                    columns={3}
                    value={config.notificationCenterAppearance ?? config.appearance ?? "auto"}
                    options={themeChoices}
                    onChange={(notificationCenterAppearance) => update({ notificationCenterAppearance })}
                  />
                </SubRow>
              </Card>
              <Card title={t.controlCenterTitle}>
                <Row icon={<SettingIcon name="menu" />} label={t.menuBarControlCenter} hint={t.menuBarControlCenterHint}>
                  <Toggle
                    label={t.menuBarControlCenter}
                    checked={config.menuBarControlCenter ?? true}
                    onChange={(menuBarControlCenter) => update({ menuBarControlCenter })}
                  />
                </Row>
                <SubRow label={t.controlCenterShowMedia} hint={t.controlCenterShowMediaHint} open={config.menuBarControlCenter ?? true}>
                  <Toggle
                    label={t.controlCenterShowMedia}
                    checked={config.controlCenterShowMedia ?? true}
                    onChange={(controlCenterShowMedia) => update({ controlCenterShowMedia })}
                  />
                </SubRow>
                <SubRow label={t.controlCenterThemeSame} hint={t.controlCenterThemeSameHint} open={config.menuBarControlCenter ?? true}>
                  <Toggle
                    label={t.controlCenterThemeSame}
                    checked={config.controlCenterAppearance == null}
                    onChange={(same) => update({ controlCenterAppearance: same ? null : config.appearance ?? "auto" })}
                  />
                </SubRow>
                <SubRow label={t.controlCenterTheme} stacked open={(config.menuBarControlCenter ?? true) && config.controlCenterAppearance != null}>
                  <VisualChoices<Appearance>
                    label={t.controlCenterTheme}
                    hideLabel
                    columns={3}
                    value={config.controlCenterAppearance ?? config.appearance ?? "auto"}
                    options={themeChoices}
                    onChange={(controlCenterAppearance) => update({ controlCenterAppearance })}
                  />
                </SubRow>
              </Card>
            </>
          ) : (
            <>
              <Card>
                <Row icon={<SettingIcon name="start" />} label={t.autostart}>
                  <Toggle label={t.autostart} checked={autostart} onChange={changeAutostart} />
                </Row>
                <Row icon={<SettingIcon name="language" />} label={t.language}>
                  <Select<Language>
                    label={t.language}
                    value={config.language}
                    options={[
                      { value: "auto", label: t.languageAuto },
                      ...LANGUAGE_OPTIONS,
                    ]}
                    onChange={(language) => update({ language })}
                  />
                </Row>
              </Card>
              <Card title={t.updates}>
                <Row icon={<SettingIcon name="updates" />} label={t.checkUpdates} hint={t.checkUpdatesHint}>
                  <Toggle
                    label={t.checkUpdates}
                    checked={config.checkUpdates}
                    onChange={(checkUpdates) => update({ checkUpdates })}
                  />
                </Row>
                <SubRow label={t.autoUpdate} hint={t.autoUpdateHint} open={config.checkUpdates}>
                  <Toggle
                    label={t.autoUpdate}
                    checked={config.autoUpdate}
                    onChange={(autoUpdate) => update({ autoUpdate })}
                  />
                </SubRow>
                <Row icon={<SettingIcon name="updates" />} label={t.updatesNow} hint={updateHint(t, updateState, version)}>
                  {waiting && updateState.kind !== "installing" ? (
                    <button type="button" className="push push-primary" onClick={() => install(waiting)}>
                      {t.updatesInstall}
                    </button>
                  ) : (
                    <button
                      type="button"
                      className="push"
                      disabled={updateState.kind === "checking" || updateState.kind === "installing"}
                      onClick={recheck}
                    >
                      {t.updatesCheck}
                    </button>
                  )}
                </Row>
              </Card>
              <Card title={t.detailedConfigsTitle}>
                <Row icon={<SettingIcon name="folder" />} label={t.detailedConfigsTitle} hint={t.detailedConfigsHint}>
                  <button type="button" className="push" onClick={() => void openConfigsFolder().catch(logError("open configs folder"))}>
                    {t.openConfigsFolder}
                  </button>
                </Row>
                {detailed ? (
                  <>
                    <Row label={t.detailedConfigsFileLabel} stacked>
                      <div className="config-tabs">
                        {(
                          [
                            ["dock", t.configTabDock],
                            ["menubar", t.configTabMenubar],
                            ["calendar", t.configTabCalendar],
                            ["start", t.configTabStart],
                            ["control_center", t.configTabControlCenter],
                            ["alt_tab", t.configTabAltTab],
                            ["win_tab", t.configTabWinTab],
                            ["accessories", t.configTabAccessories],
                          ] as const
                        ).map(([tabId, tabLabel]) => {
                          const selected = (activeConfigTab ?? "dock") === tabId;
                          return (
                            <button
                              key={tabId}
                              type="button"
                              className="config-tab"
                              aria-pressed={selected}
                              onClick={() => {
                                setActiveConfigTab(tabId);
                                setJsonDraft(null);
                                setJsonError(false);
                              }}
                            >
                              {tabLabel}
                            </button>
                          );
                        })}
                      </div>
                    </Row>
                    {(() => {
                      const configTab: DetailedConfigSection = activeConfigTab ?? "dock";
                      const key = DETAILED_SECTION_TO_KEY[configTab];
                      const currentSectionObj = detailed[key];
                      const formattedJson = jsonDraft ?? JSON.stringify(currentSectionObj, null, 2);
                      return (
                        <>
                          {configTab === "dock" ? (
                            <>
                              <Row label={t.configWeatherHoverScale} hint={t.configWeatherHoverScaleHint}>
                                <Slider
                                  label={t.configWeatherHoverScale}
                                  unit="×"
                                  min={1}
                                  max={1.25}
                                  step={0.01}
                                  value={detailed.dock.weatherHoverScale}
                                  onChange={(weatherHoverScale) => updateDetailed("dock", { weatherHoverScale })}
                                />
                              </Row>
                              <Row label={t.configDockCornerRadius}>
                                <Slider
                                  label={t.configDockCornerRadius}
                                  min={0}
                                  max={36}
                                  value={detailed.dock.cornerRadiusPx}
                                  onChange={(cornerRadiusPx) => updateDetailed("dock", { cornerRadiusPx })}
                                />
                              </Row>
                            </>
                          ) : configTab === "menubar" ? (
                            <Row label={t.configMenubarWheelStep}>
                              <Slider
                                label={t.configMenubarWheelStep}
                                unit="%"
                                min={1}
                                max={20}
                                value={detailed.menubar.volumeWheelStepPercent}
                                onChange={(volumeWheelStepPercent) => updateDetailed("menubar", { volumeWheelStepPercent })}
                              />
                            </Row>
                          ) : configTab === "calendar" ? (
                            <Row label={t.configCalendarFocusDefault}>
                              <Slider
                                label={t.configCalendarFocusDefault}
                                unit="m"
                                min={5}
                                max={120}
                                step={5}
                                value={detailed.calendar.focusDefaultMinutes}
                                onChange={(focusDefaultMinutes) => updateDetailed("calendar", { focusDefaultMinutes })}
                              />
                            </Row>
                          ) : configTab === "start" ? (
                            <>
                              <Row label={t.configStartColumns}>
                                <Slider
                                  label={t.configStartColumns}
                                  unit=""
                                  min={0}
                                  max={10}
                                  value={detailed.start.columns}
                                  onChange={(columns) => updateDetailed("start", { columns })}
                                />
                              </Row>
                              <Row label={t.configStartWidthScale}>
                                <Slider
                                  label={t.configStartWidthScale}
                                  unit="×"
                                  min={0.75}
                                  max={1.5}
                                  step={0.05}
                                  value={detailed.start.panelWidthScale}
                                  onChange={(panelWidthScale) => updateDetailed("start", { panelWidthScale })}
                                />
                              </Row>
                            </>
                          ) : configTab === "control_center" ? (
                            <>
                              <Row label={t.configControlCenterSoundOutput}>
                                <Toggle
                                  label={t.configControlCenterSoundOutput}
                                  checked={detailed.controlCenter.showSoundOutput}
                                  onChange={(showSoundOutput) => updateDetailed("control_center", { showSoundOutput })}
                                />
                              </Row>
                              <Row label={t.configControlCenterProject}>
                                <Toggle
                                  label={t.configControlCenterProject}
                                  checked={detailed.controlCenter.showProject}
                                  onChange={(showProject) => updateDetailed("control_center", { showProject })}
                                />
                              </Row>
                              <Row label={t.configControlCenterAccessibility}>
                                <Toggle
                                  label={t.configControlCenterAccessibility}
                                  checked={detailed.controlCenter.showAccessibility}
                                  onChange={(showAccessibility) => updateDetailed("control_center", { showAccessibility })}
                                />
                              </Row>
                            </>
                          ) : configTab === "alt_tab" ? (
                            <Row label={t.configAltTabCardWidth}>
                              <Slider
                                label={t.configAltTabCardWidth}
                                min={130}
                                max={320}
                                value={detailed.altTab.cardWidthPx}
                                onChange={(cardWidthPx) => updateDetailed("alt_tab", { cardWidthPx })}
                              />
                            </Row>
                          ) : configTab === "win_tab" ? (
                            <>
                              <Row label={t.configWinTabCardWidth}>
                                <Slider
                                  label={t.configWinTabCardWidth}
                                  min={150}
                                  max={360}
                                  value={detailed.winTab.cardWidthPx}
                                  onChange={(cardWidthPx) => updateDetailed("win_tab", { cardWidthPx })}
                                />
                              </Row>
                              <Row label={t.configWinTabMaxColumns}>
                                <Slider
                                  label={t.configWinTabMaxColumns}
                                  unit=""
                                  min={2}
                                  max={6}
                                  value={detailed.winTab.maxColumns}
                                  onChange={(maxColumns) => updateDetailed("win_tab", { maxColumns })}
                                />
                              </Row>
                            </>
                          ) : (
                            <Row label={t.configAccessoriesLowThreshold}>
                              <Slider
                                label={t.configAccessoriesLowThreshold}
                                unit="%"
                                min={5}
                                max={50}
                                value={detailed.accessories.lowBatteryThreshold}
                                onChange={(lowBatteryThreshold) => updateDetailed("accessories", { lowBatteryThreshold })}
                              />
                            </Row>
                          )}
                          <Row label={t.configJsonEditor} stacked>
                            <div className="config-editor-wrap">
                              <textarea
                                className="config-json"
                                aria-label={t.configJsonEditor}
                                spellCheck={false}
                                value={formattedJson}
                                onChange={(event) => {
                                  const raw = event.target.value;
                                  setJsonDraft(raw);
                                  try {
                                    const parsed = JSON.parse(raw) as unknown;
                                    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
                                      setJsonError(false);
                                      updateDetailed(configTab, parsed as Record<string, unknown>, true);
                                    } else {
                                      setJsonError(true);
                                    }
                                  } catch {
                                    setJsonError(true);
                                  }
                                }}
                              />
                              {jsonError ? <p className="config-json-error">{t.configJsonError}</p> : null}
                            </div>
                          </Row>
                        </>
                      );
                    })()}
                  </>
                ) : null}
              </Card>
              <Card>
                <Row icon={<SettingIcon name="reset" />} label={t.reset} hint={confirmingReset ? t.resetConfirmHint : t.resetHint}>
                  <button
                    type="button"
                    className={confirmingReset ? "push push-danger" : "push"}
                    onClick={reset}
                  >
                    {confirmingReset ? t.resetConfirm : t.resetButton}
                  </button>
                </Row>
              </Card>
            </>
          )}
          {failed ? (
            <div className="error" role="alert">
              <p>{t.saveError}</p>
              <details>
                <summary>{t.saveErrorDetails}</summary>
                <pre>{failed}</pre>
              </details>
              {pending.current ? <button type="button" className="push" onClick={() => void flushSettings()}>{t.saveRetry}</button> : null}
            </div>
          ) : null}
        </div>
      </main>
    </div>
  );
}

function updateHint(t: Texts, state: UpdateState, version: string): string {
  switch (state.kind) {
    case "off":
      return t.updatesOff;
    case "checking":
      return t.updatesChecking;
    case "current":
      return t.updatesCurrent.replace("{version}", version);
    case "available":
      return t.updatesAvailable.replace("{version}", state.info.version);
    case "installing":
      return t.updatesInstalling;
    case "installFailed":
      return t.updateInstallError;
    case "error":
      return t.updatesError;
  }
}

const SECTIONS: readonly SectionId[] = ["appearance", "dock", "windows", "menubar", "system"];

const THEMES: readonly Appearance[] = ["auto", "light", "dark", "frosted", "clear", "liquidGlass"];

function themeName(t: Texts, theme: Appearance): string {
  switch (theme) {
    case "auto":
      return t.themeAuto;
    case "light":
      return t.themeLight;
    case "dark":
      return t.themeDark;
    case "frosted":
      return t.themeFrosted;
    case "clear":
      return t.themeClear;
    case "liquidGlass":
      return t.themeLiquidGlass;
  }
}

/** Material presets style the shell; only explicit light/dark override Windows' app theme. */
const windowTheme = (theme: Appearance) =>
  theme === "light" || theme === "dark" ? theme : null;

function sectionTitle(t: Texts, section: SectionId): string {
  switch (section) {
    case "appearance":
      return t.appearance;
    case "dock":
      return t.dock;
    case "windows":
      return t.windows;
    case "menubar":
      return t.menuBar;
    case "system":
      return t.system;
  }
}

interface NavItemProps {
  section: SectionId;
  active: boolean;
  onSelect: () => void;
  /** Accessible text of a red badge, as macOS shows for a pending update. */
  badge?: string;
  children: string;
}

function NavItem({ section, active, onSelect, badge, children }: NavItemProps) {
  return (
    <button
      type="button"
      className="nav-item"
      aria-current={active ? "page" : undefined}
      onClick={onSelect}
    >
      <SectionIcon section={section} />
      {children}
      {badge ? (
        <span className="nav-badge" role="img" aria-label={badge}>
          1
        </span>
      ) : null}
    </button>
  );
}
