//! Persistent per-app launch counts used to rank frequently used apps first in Start.

use std::{
    collections::HashMap,
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

const MAX_USAGE_ENTRIES: usize = 512;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUsageEntry {
    pub count: u64,
    pub last_used: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct AppUsageStore {
    pub counts: HashMap<String, AppUsageEntry>,
}

/// Normalizes an app launch identifier for usage tracking and lookups.
#[must_use]
pub fn normalize_usage_key(id: &str) -> String {
    id.trim().to_ascii_lowercase()
}

/// Default location `%APPDATA%\Muelle\app-usage.json`.
#[must_use]
pub fn default_usage_path() -> PathBuf {
    PathBuf::from(env::var_os("APPDATA").unwrap_or_default())
        .join("Muelle")
        .join("app-usage.json")
}

fn unix_secs_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl AppUsageStore {
    /// Loads saved app usage counts, returning an empty store if missing or unreadable.
    #[must_use]
    pub fn load(path: &Path) -> Self {
        let Ok(text) = fs::read_to_string(path) else {
            return Self::default();
        };
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        serde_json::from_str::<Self>(text).unwrap_or_default()
    }

    /// Atomically persists the usage store, trimming stale low-frequency entries past the cap.
    pub fn save(&mut self, path: &Path) -> io::Result<()> {
        self.trim();
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        let temp = path.with_extension("json.tmp");
        let mut file = fs::File::create(&temp)?;
        file.write_all(json.as_bytes())?;
        file.sync_all()?;
        drop(file);
        if let Err(err) = fs::rename(&temp, path) {
            let _ = fs::remove_file(path);
            if fs::rename(&temp, path).is_err() {
                let _ = fs::remove_file(&temp);
                return Err(err);
            }
        }
        Ok(())
    }

    /// Records one app launch under `id` and an optional canonical desktop alias `canonical_alt`.
    pub fn record_launch(&mut self, id: &str, canonical_alt: Option<&str>) {
        self.record_launch_at(id, canonical_alt, unix_secs_now());
    }

    fn record_launch_at(&mut self, id: &str, canonical_alt: Option<&str>, now: u64) {
        let primary = normalize_usage_key(id);
        if primary.is_empty() {
            return;
        }
        let alt = canonical_alt
            .map(normalize_usage_key)
            .filter(|a| !a.is_empty() && a != &primary);

        let mut base = self.counts.get(&primary).copied().unwrap_or_default();
        if let Some(alt_key) = &alt
            && let Some(alt_entry) = self.counts.get(alt_key)
            && alt_entry.count > base.count
        {
            base = *alt_entry;
        }
        let updated = AppUsageEntry {
            count: base.count.saturating_add(1),
            last_used: now.max(base.last_used),
        };
        self.counts.insert(primary, updated);
        if let Some(alt_key) = alt {
            self.counts.insert(alt_key, updated);
        }
        self.trim();
    }

    /// Returns `(count, last_used)` lookup map keyed by normalized lowercase app ID.
    #[must_use]
    pub fn score_map(&self) -> HashMap<String, (u64, u64)> {
        self.counts
            .iter()
            .map(|(k, v)| (k.clone(), (v.count, v.last_used)))
            .collect()
    }

    fn trim(&mut self) {
        if self.counts.len() <= MAX_USAGE_ENTRIES {
            return;
        }
        let mut entries: Vec<(String, AppUsageEntry)> = self.counts.drain().collect();
        entries.sort_by(|a, b| {
            b.1.count
                .cmp(&a.1.count)
                .then_with(|| b.1.last_used.cmp(&a.1.last_used))
                .then_with(|| a.0.cmp(&b.0))
        });
        entries.truncate(MAX_USAGE_ENTRIES);
        self.counts = entries.into_iter().collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_usage_records_increments_orders_and_persists() -> io::Result<()> {
        let dir = env::temp_dir().join(format!("muelle-usage-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("app-usage.json");

        let mut store = AppUsageStore::load(&path);
        assert!(store.counts.is_empty());

        store.record_launch_at(
            "shell:AppsFolder\\91829ab5-0e8c-406f-8cc3-73fb76d6d145",
            None,
            100,
        );
        store.record_launch_at(
            "shell:AppsFolder\\91829ab5-0e8c-406f-8cc3-73fb76d6d145",
            None,
            200,
        );
        store.record_launch_at(
            r"C:\Program Files\Notepad++\notepad++.exe",
            Some(r"c:\program files\notepad++\notepad++.exe"),
            150,
        );
        store.save(&path)?;

        let reloaded = AppUsageStore::load(&path);
        let scores = reloaded.score_map();
        assert_eq!(
            scores.get("shell:appsfolder\\91829ab5-0e8c-406f-8cc3-73fb76d6d145"),
            Some(&(2, 200))
        );
        assert_eq!(
            scores.get(r"c:\program files\notepad++\notepad++.exe"),
            Some(&(1, 150))
        );

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
