//! The badges apps put on their taskbar buttons through Windows'
//! notification platform (issue #74): the unread count of Outlook and other
//! web apps installed from Edge, Telegram (Unigram), WhatsApp... Unlike the
//! overlay icons of Teams or Slack (see `taskband`), these never reach a
//! window of ours: an app sends them to Windows as `<badge value="7"/>`, even
//! while it is closed, and Windows keeps them in its notification database.
//!
//! Windows has no API to read another app's badge, so the database is read
//! as the taskbar's own data: read-only, with the SQLite library Windows
//! ships (`winsqlite3.dll`), only the badge rows (never notification text).
//! A background thread asks once a second whether anything was written
//! (`PRAGMA data_version`, a few microseconds) and reads the badges again
//! only then. If the database cannot be read (another Windows version, a
//! schema change), there are simply no such badges.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, PoisonError,
        mpsc::{self, RecvTimeoutError},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::PostMessageW,
};

use crate::winsqlite::Database;

/// How often the thread asks whether the database changed.
const CHECK_EVERY: Duration = Duration::from_secs(1);

/// What an app's badge shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Badge {
    /// An unread count, more than zero.
    Count(u32),
    /// A glyph without a number (new message, alert...): shown as a dot.
    Dot,
}

impl Badge {
    /// The text in the badge: the count, or `99+`; nothing for a dot.
    #[must_use]
    pub fn text(self) -> String {
        match self {
            Self::Count(count) if count > 99 => "99+".to_owned(),
            Self::Count(count) => count.to_string(),
            Self::Dot => String::new(),
        }
    }
}

/// Reads a badge payload (`<badge value="7"/>`). Zero, `none` or no value
/// mean no badge.
#[must_use]
pub fn parse(payload: &str) -> Option<Badge> {
    let start = payload.find("value=")? + "value=".len();
    let quote = payload[start..].chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let value = &payload[start + 1..];
    let value = &value[..value.find(quote)?];
    match value.trim() {
        "" | "none" => None,
        number if number.bytes().all(|byte| byte.is_ascii_digit()) => {
            // Too long a number still means "many".
            let count = number.parse::<u32>().unwrap_or(u32::MAX);
            (count > 0).then_some(Badge::Count(count))
        }
        _ => Some(Badge::Dot),
    }
}

/// Watches the badges in the background; tells `window` with `message`
/// whenever they change.
pub struct Watch {
    badges: Arc<Mutex<HashMap<String, Badge>>>,
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Watch {
    /// `None` when the database cannot be read here.
    #[must_use]
    pub fn start(window: HWND, message: u32) -> Option<Self> {
        let path = database_path()?;
        let badges = Arc::new(Mutex::new(HashMap::new()));
        let shared = Arc::clone(&badges);
        let (stop, stopped) = mpsc::channel();
        let (ready, opened) = mpsc::channel();
        let window = window.0 as isize;
        let thread = thread::Builder::new()
            .name("muelle-badges".into())
            .spawn(move || {
                crate::power::set_thread_efficiency(true);
                let Some(database) = open_badges_database(&path) else {
                    let _ = ready.send(false);
                    return;
                };
                let _ = ready.send(true);
                let mut version = None;
                loop {
                    let now = database.data_version();
                    if now.is_some() && now != version {
                        version = now;
                        if let Some(read) = read_badges(&database) {
                            let mut current = shared.lock().unwrap_or_else(PoisonError::into_inner);
                            if *current != read {
                                *current = read;
                                drop(current);
                                // SAFETY: Posts a message with no data to the dock's window.
                                unsafe {
                                    let _ = PostMessageW(
                                        Some(HWND(window as *mut _)),
                                        message,
                                        WPARAM(0),
                                        LPARAM(0),
                                    );
                                }
                            }
                        }
                    }
                    match stopped.recv_timeout(CHECK_EVERY) {
                        Err(RecvTimeoutError::Timeout) => {}
                        _ => return,
                    }
                }
            })
            .ok()?;
        if opened.recv().unwrap_or(false) {
            Some(Self {
                badges,
                stop: Some(stop),
                thread: Some(thread),
            })
        } else {
            let _ = thread.join();
            crate::log::line("insignias de Windows: no se pudo leer su base de datos");
            None
        }
    }

    /// Each app's badge, by its AppUserModelID.
    #[must_use]
    pub fn badges(&self) -> HashMap<String, Badge> {
        self.badges
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // Ends the wait at once.
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn database_path() -> Option<String> {
    let local = std::env::var("LOCALAPPDATA").ok()?;
    Some(format!(
        r"{local}\Microsoft\Windows\Notifications\wpndatabase.db"
    ))
}

fn open_badges_database(path: &str) -> Option<Database> {
    let database = Database::open_readonly(path)?;
    read_badges(&database)?;
    Some(database)
}

fn read_badges(database: &Database) -> Option<HashMap<String, Badge>> {
    let mut badges = HashMap::new();
    database.query(
        "SELECT h.PrimaryId, n.Payload FROM Notification n \
         JOIN NotificationHandler h ON h.RecordId = n.HandlerId \
         WHERE n.Type = 'badge'",
        |database, statement| {
            let app = database.text(statement, 0);
            if let Some(badge) = parse(&database.text(statement, 1))
                && !app.is_empty()
            {
                badges.insert(app, badge);
            }
        },
    )?;
    Some(badges)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn badge_payloads_become_counts_dots_or_nothing() {
        assert_eq!(parse(r#"<badge value="7"/>"#), Some(Badge::Count(7)));
        assert_eq!(
            parse(r#"<badge version="1" value='12'/>"#),
            Some(Badge::Count(12))
        );
        assert_eq!(parse(r#"<badge value="newMessage"/>"#), Some(Badge::Dot));
        assert_eq!(parse(r#"<badge value="alert"/>"#), Some(Badge::Dot));
        assert_eq!(parse(r#"<badge value="0"/>"#), None);
        assert_eq!(parse(r#"<badge value="none"/>"#), None);
        assert_eq!(parse("<badge/>"), None);
        assert_eq!(parse(""), None);
        assert_eq!(Badge::Count(4000).text(), "99+");
        assert_eq!(Badge::Count(7).text(), "7");
        assert_eq!(Badge::Dot.text(), "");
    }

    /// Reads this machine's notification database, read-only. Prints only
    /// how many badges there are, never which apps or what they say.
    #[test]
    #[ignore = "reads the local Windows notification database"]
    fn the_notification_database_reads_here() -> Result<(), &'static str> {
        let path = database_path().ok_or("LOCALAPPDATA")?;
        let database = open_badges_database(&path).ok_or("unreadable database")?;
        assert!(database.data_version().is_some());
        println!(
            "badges: {}",
            read_badges(&database).map_or(0, |badges| badges.len())
        );
        Ok(())
    }
}
