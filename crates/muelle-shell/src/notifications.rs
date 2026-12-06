//! Read-only Windows toast notification reader and Muelle Notification Center state.
//!
//! Reads a safe snapshot copy of `%LOCALAPPDATA%\Microsoft\Windows\Notifications\wpndatabase.db`
//! using Windows' inbox `winsqlite3.dll`, never holding a lock against `WpnUserService`.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use serde::{Deserialize, Serialize};

use crate::winsqlite::Database;

const WINDOWS_EPOCH_DIFF_100NS: i64 = 116_444_736_000_000_000;
const MAX_DISMISSED_IDS: usize = 200;
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Extracted toast title, body lines, and optional local image path from a `<toast>` XML payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedToast {
    pub title: String,
    pub body: String,
    pub image_path: Option<String>,
}

/// One toast notification ready to display in Muelle's Notification Center.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationItem {
    pub id: i64,
    pub app_id: String,
    pub app_name: String,
    pub title: String,
    pub body: String,
    pub arrival_unix: i64,
    pub image_path: Option<String>,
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

/// Loads recent Windows toast notifications safely via a temp snapshot copy.
#[must_use]
pub fn load_recent() -> Vec<NotificationItem> {
    let Some(path) = windows_db_path() else {
        return Vec::new();
    };
    read_from_db_path(&path)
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
    Some(ParsedToast {
        title,
        body,
        image_path,
    })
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
        let app_name = resolve_app_name(&primary_id, &parsed.title);
        items.push(NotificationItem {
            id,
            app_id: primary_id,
            app_name,
            title: parsed.title,
            body: parsed.body,
            arrival_unix,
            image_path: parsed.image_path,
        });
    });
    items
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
