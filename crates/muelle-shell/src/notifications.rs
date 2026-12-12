//! Read-only Windows toast notification reader and Muelle Notification Center state.
//!
//! Reads a safe snapshot copy of `%LOCALAPPDATA%\Microsoft\Windows\Notifications\wpndatabase.db`
//! using Windows' inbox `winsqlite3.dll`, never holding a lock against `WpnUserService`.

use std::{
    collections::HashMap,
    env, fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use serde::{Deserialize, Serialize};
use windows::{
    Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS},
        Storage::Packaging::Appx::GetPackagesByPackageFamily,
        UI::Shell::SHLoadIndirectString,
    },
    core::{HSTRING, PWSTR},
};

use crate::winsqlite::Database;

const WINDOWS_EPOCH_DIFF_100NS: i64 = 116_444_736_000_000_000;
const MAX_DISMISSED_IDS: usize = 200;
const MAX_HISTORY_ITEMS: usize = 40;
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Action button advertised by a `<toast>` XML payload (`<action .../>`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToastActionButton {
    pub content: String,
    pub arguments: String,
    pub activation_type: String,
}

/// Extracted toast title, body lines, optional local image path, scenario, and actions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedToast {
    pub title: String,
    pub body: String,
    pub image_path: Option<String>,
    pub scenario: Option<String>,
    pub actions: Vec<ToastActionButton>,
}

/// One toast notification ready to display in Muelle's Notification Center.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationItem {
    pub id: i64,
    pub app_id: String,
    pub app_name: String,
    pub title: String,
    pub body: String,
    pub arrival_unix: i64,
    pub image_path: Option<String>,
    #[serde(default)]
    pub scenario: Option<String>,
    #[serde(default)]
    pub actions: Vec<ToastActionButton>,
}

impl NotificationItem {
    /// Returns `true` for alarm, timer, reminder, or incoming-call alerts
    /// that require explicit dismiss/snooze rather than transient auto-expiry.
    #[must_use]
    pub fn is_alarm_like(&self) -> bool {
        if self.scenario.as_deref().is_some_and(|s| {
            s.eq_ignore_ascii_case("alarm")
                || s.eq_ignore_ascii_case("reminder")
                || s.eq_ignore_ascii_case("incomingCall")
        }) {
            return true;
        }
        self.actions.iter().any(|action| {
            let args = action.arguments.to_ascii_lowercase();
            args.contains("action=dismiss")
                || args.contains("action=snooze")
                || args.contains("type=alarm")
                || args.contains("type=timer")
        })
    }
}

/// Persisted user state for Muelle's Notification Center (DND + dismissed/cleared cutoff).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct NotificationState {
    pub dnd: bool,
    pub cleared_before: i64,
    pub dismissed_ids: Vec<i64>,
}

impl NotificationState {
    /// Returns the per-user state file under `%LOCALAPPDATA%\Muelle\notifications-state.json`.
    #[must_use]
    pub fn default_path() -> PathBuf {
        PathBuf::from(env::var_os("LOCALAPPDATA").unwrap_or_default())
            .join("Muelle")
            .join("notifications-state.json")
    }

    /// Loads saved state, returning defaults cleanly when missing or unreadable.
    #[must_use]
    pub fn load(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    /// Atomically persists state to `path`.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let temp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(self)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        fs::write(&temp, text)?;
        fs::rename(&temp, path)
    }

    /// Marks one notification ID as dismissed without hiding newer items.
    pub fn dismiss(&mut self, id: i64) {
        if !self.dismissed_ids.contains(&id) {
            self.dismissed_ids.push(id);
            if self.dismissed_ids.len() > MAX_DISMISSED_IDS {
                let overflow = self.dismissed_ids.len() - MAX_DISMISSED_IDS;
                self.dismissed_ids.drain(0..overflow);
            }
        }
    }

    /// Clears all notifications received at or before `latest_unix`.
    pub fn clear_all(&mut self, latest_unix: i64) {
        if latest_unix > self.cleared_before {
            self.cleared_before = latest_unix;
        }
    }
}

/// Filters items against dismissed IDs and the clear-all arrival timestamp cutoff.
#[must_use]
pub fn filter_visible(
    items: &[NotificationItem],
    state: &NotificationState,
) -> Vec<NotificationItem> {
    items
        .iter()
        .filter(|item| {
            item.arrival_unix > state.cleared_before && !state.dismissed_ids.contains(&item.id)
        })
        .cloned()
        .collect()
}

/// Path to Windows' user notification SQLite database.
#[must_use]
pub fn windows_db_path() -> Option<PathBuf> {
    let local = env::var_os("LOCALAPPDATA")?;
    Some(
        PathBuf::from(local)
            .join("Microsoft")
            .join("Windows")
            .join("Notifications")
            .join("wpndatabase.db"),
    )
}

/// Loads ONLY currently live rows from Windows' `wpndatabase.db`.
#[must_use]
pub fn load_live() -> Vec<NotificationItem> {
    let Some(path) = windows_db_path() else {
        return Vec::new();
    };
    read_from_db_path(&path)
}

/// Returns the per-user non-alarm notification history cache path.
#[must_use]
pub fn default_history_path() -> PathBuf {
    PathBuf::from(env::var_os("LOCALAPPDATA").unwrap_or_default())
        .join("Muelle")
        .join("notifications-history.json")
}

/// Persists recently arrived non-alarm notifications to `path` so suppressing
/// Windows' native banner never loses non-alarm notifications from Notification Center.
/// Alarm/timer items are intentionally never cached here so dismissed alarms vanish cleanly.
pub fn record_non_alarm_history_at(path: &Path, items: &[NotificationItem]) -> io::Result<()> {
    let additions: Vec<NotificationItem> = items
        .iter()
        .filter(|item| !item.is_alarm_like())
        .cloned()
        .collect();
    if additions.is_empty() {
        return Ok(());
    }
    let mut merged = load_history_at(path);
    for item in additions {
        if let Some(existing) = merged.iter_mut().find(|entry| entry.id == item.id) {
            *existing = item;
        } else {
            merged.push(item);
        }
    }
    save_history_at(path, merged)
}

/// Records non-alarm notifications into `%LOCALAPPDATA%\Muelle\notifications-history.json`.
pub fn record_non_alarm_history(items: &[NotificationItem]) {
    let _ = record_non_alarm_history_at(&default_history_path(), items);
}

/// Drops dismissed/cleared items from the local non-alarm history cache.
pub fn prune_non_alarm_history(state: &NotificationState) {
    let path = default_history_path();
    let existing = load_history_at(&path);
    if existing.is_empty() {
        return;
    }
    let kept = filter_visible(&existing, state);
    if kept.len() != existing.len() {
        let _ = save_history_at(&path, kept);
    }
}

fn load_history_at(path: &Path) -> Vec<NotificationItem> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut items: Vec<NotificationItem> = serde_json::from_str(&raw).unwrap_or_default();
    items.retain(|item| !item.is_alarm_like());
    items
}

fn save_history_at(path: &Path, mut items: Vec<NotificationItem>) -> io::Result<()> {
    items.retain(|item| !item.is_alarm_like());
    items.sort_by(|a, b| {
        b.arrival_unix
            .cmp(&a.arrival_unix)
            .then_with(|| b.id.cmp(&a.id))
    });
    items.truncate(MAX_HISTORY_ITEMS);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension("json.tmp");
    let text = serde_json::to_string_pretty(&items)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    fs::write(&temp, text)?;
    fs::rename(&temp, path)
}

/// Merges live `wpndatabase.db` items with cached non-alarm history.
#[must_use]
pub fn merge_live_and_history(
    live: Vec<NotificationItem>,
    history_path: &Path,
) -> Vec<NotificationItem> {
    let mut merged = live;
    for cached in load_history_at(history_path) {
        if !merged.iter().any(|item| item.id == cached.id) {
            merged.push(cached);
        }
    }
    merged.sort_by(|a, b| {
        b.arrival_unix
            .cmp(&a.arrival_unix)
            .then_with(|| b.id.cmp(&a.id))
    });
    merged.truncate(MAX_HISTORY_ITEMS);
    merged
}

/// Loads recent Windows toast notifications merged with non-alarm local history.
#[must_use]
pub fn load_recent() -> Vec<NotificationItem> {
    merge_live_and_history(load_live(), &default_history_path())
}

/// Returns whether notification `id` still exists in Windows' live `wpndatabase.db`.
#[must_use]
pub fn is_item_live(id: i64) -> bool {
    load_live().iter().any(|item| item.id == id)
}

/// Suppresses Windows' native duplicate `ToastCenter` banner when Muelle's custom
/// toasts are enabled.
pub fn suppress_native_toast_banner(live_items: &[NotificationItem], has_live_alarm: bool) -> bool {
    crate::notifications_uia::suppress_native_toast_banner(live_items, has_live_alarm)
}

/// Invokes a real toast action or alarm dismiss button via Windows UI Automation.
pub fn invoke_toast_action(item: &NotificationItem, action: Option<&ToastActionButton>) -> bool {
    crate::notifications_uia::invoke_toast_action(item, action)
}

/// Runs `invoke_toast_action` on a detached worker thread so the Dock UI thread never blocks.
pub fn invoke_toast_action_async(item: NotificationItem, action: Option<ToastActionButton>) {
    let _ = std::thread::Builder::new()
        .name("muelle-toast-action".to_owned())
        .spawn(move || {
            let _ = crate::notifications_uia::invoke_toast_action(&item, action.as_ref());
        });
}

/// Clears live Windows notifications (and alarm banners) asynchronously in Action Center.
pub fn clear_all_notifications_async(items: Vec<NotificationItem>) {
    let _ = std::thread::Builder::new()
        .name("muelle-toast-clear".to_owned())
        .spawn(move || {
            let _ = crate::notifications_uia::clear_all_in_action_center(&items);
        });
}

/// Converts a Windows FILETIME (100-ns ticks since 1601-01-01) to Unix seconds.
#[must_use]
pub const fn filetime_to_unix_secs(filetime: i64) -> Option<i64> {
    if filetime <= WINDOWS_EPOCH_DIFF_100NS {
        None
    } else {
        Some((filetime - WINDOWS_EPOCH_DIFF_100NS) / 10_000_000)
    }
}

/// Extracts a human-readable app label from a `NotificationHandler.PrimaryId`.
#[must_use]
pub fn app_label_from_primary_id(primary_id: &str) -> String {
    let trimmed = primary_id.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some(rest) = trimmed.strip_prefix("electron.app.") {
        return rest.to_owned();
    }
    if let Some((pkg, entry)) = trimmed.split_once('!') {
        if !entry.is_empty() && !entry.eq_ignore_ascii_case("App") {
            return entry.to_owned();
        }
        let family = pkg.split('_').next().unwrap_or(pkg);
        return family.rsplit('.').next().unwrap_or(family).to_owned();
    }
    let tail = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
    tail.strip_suffix(".exe")
        .or_else(|| tail.strip_suffix(".EXE"))
        .unwrap_or(tail)
        .to_owned()
}

/// Parses `<toast>...</toast>` XML payloads into title and body lines.
#[must_use]
pub fn parse_toast_payload(raw: &[u8]) -> Option<ParsedToast> {
    let xml = String::from_utf8_lossy(raw);
    let trimmed = xml.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.contains("<toast") || lower.starts_with("<badge") || lower.starts_with("<tile") {
        return None;
    }
    let mut texts = Vec::new();
    let mut cursor = 0;
    while let Some(rel_start) = lower[cursor..].find("<text") {
        let start = cursor + rel_start;
        let after_tag_name = &trimmed[start + 5..];
        let Some(first_ch) = after_tag_name.chars().next() else {
            break;
        };
        if !first_ch.is_whitespace() && first_ch != '>' && first_ch != '/' {
            cursor = start + 5;
            continue;
        }
        let Some(rel_open_end) = trimmed[start..].find('>') else {
            break;
        };
        let open_end = start + rel_open_end;
        if trimmed[..open_end].ends_with('/') {
            cursor = open_end + 1;
            continue;
        }
        let content_start = open_end + 1;
        let Some(rel_close) = lower[content_start..].find("</text>") else {
            break;
        };
        let content_end = content_start + rel_close;
        let decoded = parse_text_content(trimmed[content_start..content_end].trim());
        if !decoded.is_empty() {
            texts.push(decoded);
        }
        cursor = content_end + "</text>".len();
    }
    let mut iter = texts.into_iter();
    let title = iter.next()?;
    let body = iter.collect::<Vec<_>>().join("\n");
    let image_path = extract_toast_image(trimmed, &lower);
    let mut scenario = extract_toast_scenario(trimmed, &lower);
    if scenario.is_none() && has_looping_alarm_audio(trimmed, &lower) {
        scenario = Some("alarm".to_owned());
    }
    let actions = extract_toast_actions(trimmed, &lower);
    Some(ParsedToast {
        title,
        body,
        image_path,
        scenario,
        actions,
    })
}

fn extract_toast_scenario(trimmed: &str, lower: &str) -> Option<String> {
    let start = lower.find("<toast")?;
    let rel_end = trimmed[start..].find('>')?;
    let tag = &trimmed[start..=start + rel_end];
    let tag_lower = &lower[start..=start + rel_end];
    let raw = xml_attr(tag, tag_lower, "scenario")?;
    let val = decode_xml_entities(&raw).trim().to_owned();
    (!val.is_empty()).then_some(val)
}

fn has_looping_alarm_audio(trimmed: &str, lower: &str) -> bool {
    let mut cursor = 0;
    while let Some(rel) = lower[cursor..].find("<audio") {
        let start = cursor + rel;
        let Some(first_ch) = trimmed[start + 6..].chars().next() else {
            break;
        };
        if !first_ch.is_whitespace() && first_ch != '>' && first_ch != '/' {
            cursor = start + 6;
            continue;
        }
        let Some(rel_end) = trimmed[start..].find('>') else {
            break;
        };
        let tag = &trimmed[start..=start + rel_end];
        let tag_lower = &lower[start..=start + rel_end];
        let loops =
            xml_attr(tag, tag_lower, "loop").is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));
        let alarm_src = xml_attr(tag, tag_lower, "src").is_some_and(|s| {
            let sl = s.to_ascii_lowercase();
            sl.contains("notification.looping.alarm") || sl.contains("notification.looping.call")
        });
        if loops || alarm_src {
            return true;
        }
        cursor = start + rel_end + 1;
    }
    false
}

fn extract_toast_actions(trimmed: &str, lower: &str) -> Vec<ToastActionButton> {
    const MAX_ACTIONS: usize = 4;
    let mut out = Vec::new();
    let mut cursor = 0;
    while let Some(rel) = lower[cursor..].find("<action") {
        let start = cursor + rel;
        let Some(first_ch) = trimmed[start + 7..].chars().next() else {
            break;
        };
        if !first_ch.is_whitespace() && first_ch != '>' && first_ch != '/' {
            cursor = start + 7;
            continue;
        }
        let Some(rel_end) = trimmed[start..].find('>') else {
            break;
        };
        let tag = &trimmed[start..=start + rel_end];
        let tag_lower = &lower[start..=start + rel_end];
        let is_context_menu = xml_attr(tag, tag_lower, "placement")
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("contextmenu"));
        if is_context_menu {
            cursor = start + rel_end + 1;
            continue;
        }
        let activation_type = xml_attr(tag, tag_lower, "activationtype")
            .map(|v| decode_xml_entities(&v).trim().to_ascii_lowercase())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "foreground".to_owned());
        let arguments = xml_attr(tag, tag_lower, "arguments")
            .map(|v| decode_xml_entities(&v))
            .unwrap_or_default();
        let mut content = xml_attr(tag, tag_lower, "content")
            .map(|v| decode_xml_entities(&v).trim().to_owned())
            .unwrap_or_default();
        if content.is_empty() && activation_type == "system" {
            if arguments.eq_ignore_ascii_case("dismiss") {
                content = "Dismiss".to_owned();
            } else if arguments.eq_ignore_ascii_case("snooze") {
                content = "Snooze".to_owned();
            }
        }
        if !content.is_empty() {
            out.push(ToastActionButton {
                content,
                arguments,
                activation_type,
            });
            if out.len() >= MAX_ACTIONS {
                break;
            }
        }
        cursor = start + rel_end + 1;
    }
    out
}

fn parse_text_content(raw: &str) -> String {
    const CDATA_OPEN: &str = "<![CDATA[";
    const CDATA_CLOSE: &str = "]]>";
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(open) = rest.find(CDATA_OPEN) {
        let before = &rest[..open];
        if !before.is_empty() {
            out.push_str(&decode_xml_entities(before));
        }
        let after_open = &rest[open + CDATA_OPEN.len()..];
        if let Some(close) = after_open.find(CDATA_CLOSE) {
            out.push_str(&after_open[..close]);
            rest = &after_open[close + CDATA_CLOSE.len()..];
        } else {
            out.push_str(after_open);
            rest = "";
            break;
        }
    }
    if !rest.is_empty() {
        out.push_str(&decode_xml_entities(rest));
    }
    out.trim().to_owned()
}

fn extract_toast_image(trimmed: &str, lower: &str) -> Option<String> {
    let mut cursor = 0;
    let mut fallback = None;
    while let Some(rel) = lower[cursor..].find("<image") {
        let start = cursor + rel;
        let Some(first_ch) = trimmed[start + 6..].chars().next() else {
            break;
        };
        if !first_ch.is_whitespace() && first_ch != '>' && first_ch != '/' {
            cursor = start + 6;
            continue;
        }
        let Some(rel_end) = trimmed[start..].find('>') else {
            break;
        };
        let tag = &trimmed[start..=start + rel_end];
        let tag_lower = &lower[start..=start + rel_end];
        if let Some(src) = xml_attr(tag, tag_lower, "src")
            && let Some(local) = normalize_local_image_src(&decode_xml_entities(&src))
        {
            let placement = xml_attr(tag, tag_lower, "placement");
            if placement
                .as_deref()
                .is_some_and(|p| p.eq_ignore_ascii_case("applogooverride"))
            {
                return Some(local);
            }
            if fallback.is_none() {
                fallback = Some(local);
            }
        }
        cursor = start + rel_end + 1;
    }
    fallback
}

fn xml_attr(tag: &str, tag_lower: &str, attr: &str) -> Option<String> {
    let mut cursor = 0;
    while let Some(rel) = tag_lower[cursor..].find(attr) {
        let pos = cursor + rel;
        if pos > 0 && !tag_lower.as_bytes()[pos - 1].is_ascii_whitespace() {
            cursor = pos + attr.len();
            continue;
        }
        let after = tag[pos + attr.len()..].trim_start();
        if let Some(eq_rest) = after.strip_prefix('=') {
            let val_start = eq_rest.trim_start();
            let quote = val_start.chars().next()?;
            if quote == '"' || quote == '\'' {
                let inner = &val_start[quote.len_utf8()..];
                if let Some(end) = inner.find(quote) {
                    return Some(inner[..end].to_owned());
                }
            }
        }
        cursor = pos + attr.len();
    }
    None
}

fn normalize_local_image_src(src: &str) -> Option<String> {
    let trimmed = src.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("ms-appx:")
        || lower.starts_with("ms-appdata:")
    {
        return None;
    }
    let path_str = if let Some(rest) = trimmed
        .strip_prefix("file:///")
        .or_else(|| trimmed.strip_prefix("FILE:///"))
    {
        percent_decode(rest).replace('/', "\\")
    } else if let Some(rest) = trimmed
        .strip_prefix("file://")
        .or_else(|| trimmed.strip_prefix("FILE://"))
    {
        format!("\\\\{}", percent_decode(rest).replace('/', "\\"))
    } else {
        trimmed.to_owned()
    };
    Path::new(&path_str).is_file().then_some(path_str)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push(((h << 4) | l) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn decode_xml_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';') {
            let entity = &after[..semi];
            let decoded = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if entity.starts_with('#') => {
                    entity[1..].parse::<u32>().ok().and_then(char::from_u32)
                }
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

struct SnapshotGuard(PathBuf);

impl Drop for SnapshotGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Reads toast notifications from `source` by snapshotting the DB + WAL/SHM files into TEMP.
#[must_use]
pub fn read_from_db_path(source: &Path) -> Vec<NotificationItem> {
    if !source.is_file() {
        return Vec::new();
    }
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp_dir = env::temp_dir().join(format!("muelle-wpn-{}-{seq}", std::process::id()));
    if fs::create_dir_all(&temp_dir).is_err() {
        return Vec::new();
    }
    let _guard = SnapshotGuard(temp_dir.clone());
    let copy_path = temp_dir.join("wpndatabase.db");
    if fs::copy(source, &copy_path).is_err() {
        return Vec::new();
    }
    if let Some(src_str) = source.to_str() {
        for suffix in ["-wal", "-shm"] {
            let side = PathBuf::from(format!("{src_str}{suffix}"));
            if side.is_file() {
                let dst = PathBuf::from(format!("{}{}", copy_path.to_string_lossy(), suffix));
                let _ = fs::copy(side, dst);
            }
        }
    }
    let Some(db) = Database::open_readonly(&copy_path.to_string_lossy()) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    let mut package_cache: HashMap<String, Option<String>> = HashMap::new();
    let sql = "SELECT n.Id, COALESCE(h.PrimaryId, ''), n.ArrivalTime, n.Payload \
               FROM Notification n \
               LEFT JOIN NotificationHandler h ON n.HandlerId = h.RecordId \
               WHERE lower(n.Type) = 'toast' \
               ORDER BY n.ArrivalTime DESC LIMIT 40";
    let _ = db.query(sql, |database, stmt| {
        let id = database.int64(stmt, 0);
        let primary_id = database.text(stmt, 1);
        let arrival_unix = filetime_to_unix_secs(database.int64(stmt, 2)).unwrap_or(0);
        let payload = database.text(stmt, 3);
        let Some(parsed) = parse_toast_payload(payload.as_bytes()) else {
            return;
        };
        let full_name = package_full_name_cached(&primary_id, &mut package_cache);
        let title = resolve_ms_resource(&parsed.title, full_name.as_deref());
        let body = parsed
            .body
            .lines()
            .map(|line| resolve_ms_resource(line, full_name.as_deref()))
            .collect::<Vec<_>>()
            .join("\n");
        let app_name = resolve_app_name(&primary_id, &title);
        let actions = parsed
            .actions
            .into_iter()
            .filter_map(|mut action| {
                action.content = resolve_ms_resource(&action.content, full_name.as_deref());
                (!action.content.trim().is_empty()).then_some(action)
            })
            .collect();
        items.push(NotificationItem {
            id,
            app_id: primary_id,
            app_name,
            title,
            body,
            arrival_unix,
            image_path: parsed.image_path,
            scenario: parsed.scenario,
            actions,
        });
    });
    items
}

fn strip_ms_resource_prefix(text: &str) -> Option<&str> {
    const PREFIX: &str = "ms-resource:";
    let prefix = text.get(..PREFIX.len())?;
    if !prefix.eq_ignore_ascii_case(PREFIX) {
        return None;
    }
    text.get(PREFIX.len()..)
}

/// Resolves UWP `ms-resource:` strings using the sender package's PRI table,
/// falling back cleanly to a readable humanized label if offline or unresolved.
#[must_use]
pub fn resolve_ms_resource(text: &str, package_full_name: Option<&str>) -> String {
    let trimmed = text.trim();
    if strip_ms_resource_prefix(trimmed).is_none() {
        return text.to_owned();
    }
    if let Some(full_name) = package_full_name.filter(|s| !s.is_empty()) {
        for candidate in ms_resource_indirect_candidates(full_name, trimmed) {
            if let Some(resolved) = load_indirect_string(&candidate)
                && !resolved.eq_ignore_ascii_case(&candidate)
                && !resolved.starts_with("@{")
            {
                return resolved;
            }
        }
    }
    if let Some(direct) = load_indirect_string(trimmed)
        && !direct.eq_ignore_ascii_case(trimmed)
        && !direct.starts_with("@{")
    {
        return direct;
    }
    humanize_ms_resource_key(trimmed)
}

fn package_full_name_cached(
    primary_id: &str,
    cache: &mut HashMap<String, Option<String>>,
) -> Option<String> {
    let family = primary_id.split('!').next()?.trim();
    if family.is_empty() || !family.contains('_') {
        return None;
    }
    if let Some(found) = cache.get(family) {
        return found.clone();
    }
    let resolved = query_package_full_name(family);
    cache.insert(family.to_owned(), resolved.clone());
    resolved
}

fn query_package_full_name(package_family: &str) -> Option<String> {
    let family_h = HSTRING::from(package_family);
    let mut count = 0u32;
    let mut buffer_len = 0u32;
    // SAFETY: Standard two-call buffer sizing query with null output pointers.
    let first =
        unsafe { GetPackagesByPackageFamily(&family_h, &mut count, None, &mut buffer_len, None) };
    if first != ERROR_INSUFFICIENT_BUFFER || count == 0 || buffer_len == 0 {
        return None;
    }
    let mut ptrs = vec![PWSTR::null(); count as usize];
    let mut buffer = vec![0u16; buffer_len as usize];
    // SAFETY: Caller-allocated arrays satisfy the exact lengths returned above.
    let second = unsafe {
        GetPackagesByPackageFamily(
            &family_h,
            &mut count,
            Some(ptrs.as_mut_ptr()),
            &mut buffer_len,
            Some(PWSTR(buffer.as_mut_ptr())),
        )
    };
    if second != ERROR_SUCCESS || count == 0 {
        return None;
    }
    let first_ptr = ptrs[0];
    if first_ptr.0.is_null() {
        return None;
    }
    // SAFETY: `GetPackagesByPackageFamily` nul-terminated the string inside `buffer`.
    unsafe { first_ptr.to_string().ok() }.filter(|s| !s.is_empty())
}

fn ms_resource_indirect_candidates(package_full_name: &str, uri: &str) -> Vec<String> {
    let pkg_name = package_full_name.split('_').next().unwrap_or("");
    let Some(rest) = strip_ms_resource_prefix(uri) else {
        return Vec::new();
    };
    let mut candidates = Vec::with_capacity(4);
    if let Some(after_slashes) = rest.strip_prefix("//") {
        if let Some(rel) = after_slashes.strip_prefix('/') {
            if !pkg_name.is_empty() {
                candidates.push(format!(
                    "@{{{package_full_name}?ms-resource://{pkg_name}/{rel}}}"
                ));
            }
            candidates.push(format!("@{{{package_full_name}?{uri}}}"));
        } else {
            candidates.push(format!("@{{{package_full_name}?{uri}}}"));
        }
        return candidates;
    }
    let rel = rest.trim_start_matches('/');
    if !rel.is_empty() {
        if !pkg_name.is_empty() {
            if !rel.contains('/') {
                candidates.push(format!(
                    "@{{{package_full_name}?ms-resource://{pkg_name}/Resources/{rel}}}"
                ));
            }
            candidates.push(format!(
                "@{{{package_full_name}?ms-resource://{pkg_name}/{rel}}}"
            ));
        }
        if !rel.contains('/') {
            candidates.push(format!(
                "@{{{package_full_name}?ms-resource:///Resources/{rel}}}"
            ));
        }
    }
    candidates.push(format!("@{{{package_full_name}?{uri}}}"));
    candidates
}

fn load_indirect_string(indirect: &str) -> Option<String> {
    let mut buffer = [0u16; 512];
    // SAFETY: Writes nul-terminated UTF-16 output into bounded stack buffer.
    if unsafe { SHLoadIndirectString(&HSTRING::from(indirect), &mut buffer, None) }.is_ok() {
        let len = buffer
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(buffer.len());
        if len > 0 {
            return Some(String::from_utf16_lossy(&buffer[..len]));
        }
    }
    None
}

fn humanize_ms_resource_key(uri: &str) -> String {
    let key = strip_ms_resource_prefix(uri)
        .unwrap_or(uri)
        .rsplit(['/', ':'])
        .find(|seg| !seg.is_empty())
        .unwrap_or(uri);
    let mut out = String::with_capacity(key.len() + 4);
    let mut prev_lower = false;
    for ch in key.chars() {
        if ch == '_' || ch == '-' || ch == '.' {
            if !out.ends_with(' ') && !out.is_empty() {
                out.push(' ');
            }
            prev_lower = false;
            continue;
        }
        if prev_lower && ch.is_uppercase() && !out.ends_with(' ') {
            out.push(' ');
        }
        prev_lower = ch.is_lowercase();
        out.push(ch);
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        uri.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn resolve_app_name(primary_id: &str, fallback_title: &str) -> String {
    if !primary_id.is_empty() {
        let query = if primary_id.contains('!') {
            format!("shell:AppsFolder\\{primary_id}")
        } else {
            primary_id.to_owned()
        };
        let display = crate::names::display_name(&query);
        if !display.is_empty() && !display.eq_ignore_ascii_case(&query) {
            return display;
        }
        let label = app_label_from_primary_id(primary_id);
        if !label.is_empty() {
            return label;
        }
    }
    fallback_title.to_owned()
}
